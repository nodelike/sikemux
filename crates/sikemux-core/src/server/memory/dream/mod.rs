//! Dreaming Memory orchestrator: idle consolidation scheduler, cost/token budget breakers,
//! cache-safe `memory-delta` sideband emission (preserving frozen `PinnedBrief` prefixes),
//! and `DreamReMineHook` extension seam for source-grounded strategic signals.

pub(crate) mod consolidate;
pub(crate) mod disambiguate;
pub(crate) mod store;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_agents::launch::providers::{AnthropicAuth, Kind, Provider, Providers};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::swarm_safety::MemoryPressureLevel;
use uuid::Uuid;

use self::consolidate::{
    apply_dream_plan, build_dream_messages, collect_overlapping_entries, parse_dream_plan,
    rollback_held_from_preimage, DreamApplyReport,
};
use self::disambiguate::{
    dismiss_candidate_as_one_off, observe_candidate, CandidateSignalInput, ConfidenceTier,
    DisambiguationOutcome,
};
use self::store::{
    finish_dream_run, has_active_dream_run, insert_dream_run, latest_dream_run,
    list_candidates_for_store, list_edges_for_store, monthly_cost_usd, org_id_for_store_key,
    prune_expired_candidates, recover_stale_dream_runs, verify_org_partition, DreamRun, MemoryEdge,
    ProposedKind, RuleCandidate,
};
use crate::server::memory::{tell_clients, PERSONAL};
use crate::server::parts::Parts;
use crate::server::space::taint::TaintState;
use crate::server::swarm_safety;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

pub(crate) const DREAM_INTERVAL_MS: u64 = 12 * 60 * 60 * 1000;
pub(crate) const MIN_NEW_RUNS_FOR_DREAM: u32 = 5;
pub(crate) const MIN_NEW_UPDATES_FOR_DREAM: u32 = 25;
pub(crate) const PER_PASS_COST_CAP_USD: f64 = 0.05;
pub(crate) const PER_PASS_WRAP_UP_USD: f64 = 0.0425;
pub(crate) const MONTHLY_COST_CAP_USD: f64 = 1.50;
pub(crate) const MAX_INPUT_TOKENS: u64 = 40_000;
pub(crate) const MAX_OUTPUT_TOKENS: u32 = 4_000;
const DREAM_LLM_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone, Debug)]
pub(crate) struct DreamCompletion {
    pub(crate) text: String,
    pub(crate) input_tokens: u64,
    pub(crate) cached_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cost_usd: f64,
}

/// Pluggable async LLM backend for Dreaming consolidation (mockable for deterministic tests).
pub(crate) trait DreamBackend: Send + Sync {
    fn complete<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<DreamCompletion, String>> + Send + 'a>>;
}

/// Extension seam allowing Strategic Signal Memory (Rule #78) to hook into idle Dreaming passes
/// to re-mine source-grounded signals (`proposed_kind = "signal"`, `'supports'` edges).
#[derive(Clone, Debug)]
pub struct DreamReMineContext {
    pub store_key: String,
    pub org_id: Option<String>,
    pub dream_run_id: String,
    pub now_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DreamReMineSignal {
    pub proposed_text: String,
    #[serde(default)]
    pub about: Vec<String>,
    pub session_id: String,
    #[serde(default)]
    pub work_id: Option<String>,
    #[serde(default)]
    pub author_id: Option<String>,
    #[serde(default)]
    pub source_refs: Vec<String>,
    #[serde(default)]
    pub read_untrusted: bool,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub person_authored: bool,
}

pub trait DreamReMineHook: Send + Sync {
    fn on_dream_pass_complete(&self, ctx: &DreamReMineContext) -> Vec<DreamReMineSignal>;
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DreamRequest {
    pub(crate) store_key: String,
    #[serde(default)]
    pub(crate) org_id: Option<String>,
    #[serde(default)]
    pub(crate) manual: bool,
    #[serde(default)]
    pub(crate) new_runs_since_last: u32,
    #[serde(default)]
    pub(crate) new_updates_since_last: u32,
    #[serde(default)]
    pub(crate) trigger_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DreamPassResult {
    pub(crate) dream_run_id: Option<String>,
    pub(crate) store_key: String,
    pub(crate) status: String,
    pub(crate) applied_ops: usize,
    pub(crate) rejected_ops: Vec<String>,
    pub(crate) edges_written: usize,
    pub(crate) cost_usd: f64,
    pub(crate) summary_md: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GateDecision {
    Allow,
    Skip(String),
}

/// Evaluates freshness, host idle/pressure, stale-lock, and monthly cost gates.
pub(crate) fn check_dream_gates(
    core: &Core,
    req: &DreamRequest,
    now_ms: u64,
) -> Result<GateDecision, String> {
    verify_org_partition(&req.store_key, req.org_id.as_deref())?;

    if !req.manual {
        let safety = swarm_safety::summary(core);
        if safety.frozen {
            return Ok(GateDecision::Skip(
                "skipped_host_frozen: swarm safety freeze active".to_owned(),
            ));
        }
        if safety.active_workers > 0 {
            return Ok(GateDecision::Skip(format!(
                "skipped_host_busy: {} active worker(s)",
                safety.active_workers
            )));
        }
        if safety.memory_pressure != MemoryPressureLevel::Normal {
            return Ok(GateDecision::Skip(
                "skipped_memory_pressure: host memory pressure elevated".to_owned(),
            ));
        }
    }

    let db = core.memory().db.locked();
    let conn = db.connection();
    let _ = recover_stale_dream_runs(conn, now_ms);

    if has_active_dream_run(conn, &req.store_key).unwrap_or(false) {
        return Ok(GateDecision::Skip(
            "skipped_locked: another dream pass is already running for this store".to_owned(),
        ));
    }

    let spent_month = monthly_cost_usd(conn, &req.store_key, now_ms).unwrap_or(0.0);
    if spent_month >= MONTHLY_COST_CAP_USD {
        return Ok(GateDecision::Skip(format!(
            "skipped_monthly_budget: ${spent_month:.3} >= ${MONTHLY_COST_CAP_USD:.2} monthly cap"
        )));
    }

    if !req.manual {
        if let Ok(Some(last)) = latest_dream_run(conn, &req.store_key) {
            if now_ms.saturating_sub(last.started_at) < DREAM_INTERVAL_MS {
                return Ok(GateDecision::Skip(
                    "skipped_interval: last dream pass ran within 12 hours".to_owned(),
                ));
            }
        }
        if req.new_runs_since_last < MIN_NEW_RUNS_FOR_DREAM
            && req.new_updates_since_last < MIN_NEW_UPDATES_FOR_DREAM
        {
            return Ok(GateDecision::Skip(
                "skipped_insufficient_activity: below 5 runs and 25 entry updates".to_owned(),
            ));
        }
    }

    Ok(GateDecision::Allow)
}

/// Runs one Dreaming consolidation pass for `req.store_key`.
///
/// Cache hygiene guarantee (Track 5 Phase 1): writes updated entries to SQLite and emits
/// compact lines via `core.memory().record_change(...)` (`memory-delta` sideband) ONLY;
/// NEVER mutates an active session's frozen `PinnedBrief` static system prompt.
pub(crate) async fn run_dream_pass(
    core: &Arc<Core>,
    req: DreamRequest,
    backend: &dyn DreamBackend,
    hooks: &[&dyn DreamReMineHook],
    now_ms: u64,
) -> Result<DreamPassResult, String> {
    if let GateDecision::Skip(reason) = check_dream_gates(core, &req, now_ms)? {
        return Ok(DreamPassResult {
            dream_run_id: None,
            store_key: req.store_key,
            status: reason.clone(),
            applied_ops: 0,
            rejected_ops: Vec::new(),
            edges_written: 0,
            cost_usd: 0.0,
            summary_md: reason,
        });
    }

    let dream_run_id = format!("dream-{}", Uuid::now_v7());
    let org_id = org_id_for_store_key(&req.store_key);
    let trigger_reason = req.trigger_reason.clone().unwrap_or_else(|| {
        if req.manual {
            "manual".to_owned()
        } else {
            "idle_scheduled".to_owned()
        }
    });

    let mut run = DreamRun {
        dream_run_id: dream_run_id.clone(),
        store_key: req.store_key.clone(),
        org_id: org_id.clone(),
        trigger_reason,
        started_at: now_ms,
        finished_at: None,
        status: "running".to_owned(),
        last_run_cursor: None,
        sessions_scanned: req.new_runs_since_last,
        input_tokens: 0,
        cached_tokens: 0,
        output_tokens: 0,
        cost_usd: 0.0,
        summary_md: None,
    };

    // Insert running lock + prune expired candidates + read eligible T2/T3 candidates.
    let (candidates, existing) = {
        let db = core.memory().db.locked();
        let conn = db.connection();
        insert_dream_run(conn, &run).map_err(|e| format!("failed to start dream_run: {e}"))?;
        let _ = prune_expired_candidates(conn, now_ms);
        let cands = list_candidates_for_store(
            conn,
            &req.store_key,
            ConfidenceTier::T2SoftStanding as u8,
            now_ms,
            40,
        )
        .map_err(|e| format!("failed to list dream candidates: {e}"))?;

        let mut fts_ids = Vec::new();
        let applying = [req.store_key.clone()];
        for cand in cands.iter().take(8) {
            for hit in db.search_at(&applying, None, &cand.proposed_text, 6, now_ms) {
                fts_ids.push((hit.kind.tag().to_owned(), hit.id));
            }
        }
        drop(db);

        let state = core.memory().state.locked();
        let existing = state
            .held
            .get(&req.store_key)
            .map(|held| collect_overlapping_entries(held, &cands, &fts_ids))
            .unwrap_or_default();
        (cands, existing)
    };

    if candidates.is_empty() && existing.len() < 2 {
        run.finished_at = Some(now_ms);
        run.status = "noop_empty".to_owned();
        run.summary_md =
            Some("No standing candidates or overlapping entries to consolidate.".to_owned());
        let db = core.memory().db.locked();
        let _ = finish_dream_run(db.connection(), &run);
        return Ok(DreamPassResult {
            dream_run_id: Some(dream_run_id),
            store_key: req.store_key,
            status: run.status,
            applied_ops: 0,
            rejected_ops: Vec::new(),
            edges_written: 0,
            cost_usd: 0.0,
            summary_md: run.summary_md.unwrap_or_default(),
        });
    }

    let spent_before = {
        let db = core.memory().db.locked();
        monthly_cost_usd(db.connection(), &req.store_key, now_ms).unwrap_or(0.0)
    };
    let wrap_up_hint = (MONTHLY_COST_CAP_USD - spent_before) < PER_PASS_WRAP_UP_USD;
    let (system, user) = build_dream_messages(&req.store_key, &candidates, &existing, wrap_up_hint);

    let completion = match tokio::time::timeout(
        DREAM_LLM_TIMEOUT,
        backend.complete(&system, &user, MAX_OUTPUT_TOKENS),
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        Ok(Err(error)) => {
            run.finished_at = Some(epoch_ms().max(now_ms));
            run.status = "failed_provider".to_owned();
            run.summary_md = Some(error.clone());
            let db = core.memory().db.locked();
            let _ = finish_dream_run(db.connection(), &run);
            return Err(error);
        }
        Err(_) => {
            run.finished_at = Some(epoch_ms().max(now_ms));
            run.status = "failed_timeout".to_owned();
            run.summary_md = Some("Dreaming backend timed out".to_owned());
            let db = core.memory().db.locked();
            let _ = finish_dream_run(db.connection(), &run);
            return Err("Dreaming backend timed out".to_owned());
        }
    };

    run.input_tokens = completion.input_tokens;
    run.cached_tokens = completion.cached_tokens;
    run.output_tokens = completion.output_tokens;
    run.cost_usd = completion.cost_usd;

    // Enforce hard per-pass token & cost caps before applying any mutations.
    if completion.input_tokens > MAX_INPUT_TOKENS
        || completion.output_tokens > u64::from(MAX_OUTPUT_TOKENS)
        || completion.cost_usd > PER_PASS_COST_CAP_USD
    {
        run.finished_at = Some(epoch_ms().max(now_ms));
        run.status = "aborted_budget_cap".to_owned();
        run.summary_md = Some(format!(
            "Dream pass exceeded per-pass budget (in={} out={} cost=${:.4}).",
            completion.input_tokens, completion.output_tokens, completion.cost_usd
        ));
        let db = core.memory().db.locked();
        let _ = finish_dream_run(db.connection(), &run);
        return Ok(DreamPassResult {
            dream_run_id: Some(dream_run_id),
            store_key: req.store_key,
            status: run.status,
            applied_ops: 0,
            rejected_ops: vec![run.summary_md.clone().unwrap_or_default()],
            edges_written: 0,
            cost_usd: completion.cost_usd,
            summary_md: run.summary_md.unwrap_or_default(),
        });
    }

    let plan = match parse_dream_plan(&completion.text) {
        Ok(plan) => plan,
        Err(error) => {
            run.finished_at = Some(epoch_ms().max(now_ms));
            run.status = "failed_parse".to_owned();
            run.summary_md = Some(error.clone());
            let db = core.memory().db.locked();
            let _ = finish_dream_run(db.connection(), &run);
            return Err(error);
        }
    };

    let apply_report: DreamApplyReport = {
        let mut state = core.memory().state.locked();
        let Some(held) = state.held.get_mut(&req.store_key) else {
            run.finished_at = Some(epoch_ms().max(now_ms));
            run.status = "failed_missing_store".to_owned();
            let db = core.memory().db.locked();
            let _ = finish_dream_run(db.connection(), &run);
            return Err(format!("store `{}` not loaded in memory", req.store_key));
        };
        let report = {
            let db = core.memory().db.locked();
            apply_dream_plan(
                db.connection(),
                held,
                &dream_run_id,
                req.org_id.as_deref(),
                &plan,
                now_ms,
            )?
        };
        if report.applied_ops > 0 && !report.aborted_max_loss {
            core.memory().save(&mut state, &req.store_key);
        }
        report
    };

    // Emit cache-safe `memory-delta` sideband updates ONLY (never mutates active `PinnedBrief`).
    if !apply_report.aborted_max_loss && !apply_report.delta_lines.is_empty() {
        let change_owner = if req.store_key == PERSONAL {
            None
        } else {
            Some(req.store_key.clone())
        };
        for line in &apply_report.delta_lines {
            core.memory()
                .record_change(change_owner.clone(), line.clone());
        }
        tell_clients(core, false);
    }

    // Run optional Strategic Signal Memory re-mining hooks before locking `db` so hooks may
    // safely query Layer 1 `sources` without deadlocking on `core.memory().db`.
    if !hooks.is_empty() && !apply_report.aborted_max_loss {
        let ctx = DreamReMineContext {
            store_key: req.store_key.clone(),
            org_id: org_id.clone(),
            dream_run_id: dream_run_id.clone(),
            now_ms,
        };
        let mut mined_signals = Vec::new();
        for hook in hooks {
            mined_signals.extend(hook.on_dream_pass_complete(&ctx));
        }
        if !mined_signals.is_empty() {
            let db = core.memory().db.locked();
            for signal in mined_signals {
                let taint = signal.read_untrusted.then(|| TaintState {
                    read_untrusted: true,
                    untrusted_sources: vec!["dream_remine_hook".to_owned()],
                    updated_at: ctx.now_ms,
                    ..TaintState::default()
                });
                let input = CandidateSignalInput {
                    store_key: ctx.store_key.clone(),
                    org_id: ctx.org_id.clone(),
                    proposed_text: signal.proposed_text,
                    proposed_kind: ProposedKind::Signal,
                    about: signal.about,
                    session_id: signal.session_id,
                    work_id: signal.work_id,
                    author_id: signal.author_id,
                    source_refs: signal.source_refs,
                    taint,
                    sensitive: signal.sensitive,
                    person_authored: signal.person_authored,
                    now_ms: ctx.now_ms,
                };
                let _ = observe_candidate(db.connection(), input);
            }
        }
    }

    run.finished_at = Some(epoch_ms().max(now_ms));
    run.status = if apply_report.aborted_max_loss {
        "aborted_max_loss".to_owned()
    } else {
        "completed".to_owned()
    };
    run.summary_md = Some(apply_report.summary_md.clone());
    {
        let db = core.memory().db.locked();
        let _ = finish_dream_run(db.connection(), &run);
    }

    Ok(DreamPassResult {
        dream_run_id: Some(dream_run_id),
        store_key: req.store_key,
        status: run.status,
        applied_ops: apply_report.applied_ops,
        rejected_ops: apply_report.rejected_ops,
        edges_written: apply_report.edges_written,
        cost_usd: completion.cost_usd,
        summary_md: apply_report.summary_md,
    })
}

/// Rolls back a Dreaming pass byte-exactly using its zstd preimage and emits a cache-safe delta.
pub(crate) fn rollback_dream_run(
    core: &Core,
    store_key: &str,
    org_id: Option<&str>,
    dream_run_id: &str,
    now_ms: u64,
) -> Result<(), String> {
    {
        let mut state = core.memory().state.locked();
        let held = state
            .held
            .get_mut(store_key)
            .ok_or_else(|| format!("store `{store_key}` not loaded"))?;
        {
            let db = core.memory().db.locked();
            rollback_held_from_preimage(db.connection(), held, dream_run_id, org_id, now_ms)?;
        }
        core.memory().save(&mut state, store_key);
    }
    let change_owner = if store_key == PERSONAL {
        None
    } else {
        Some(store_key.to_owned())
    };
    core.memory().record_change(
        change_owner,
        format!("Rolled back Dream pass {dream_run_id} to pre-dream snapshot"),
    );
    tell_clients(core, false);
    Ok(())
}

/// Records an observation into the 4-signal disambiguator for `store_key`.
pub(crate) fn record_candidate_observation(
    core: &Core,
    input: CandidateSignalInput,
) -> Result<DisambiguationOutcome, String> {
    let db = core.memory().db.locked();
    observe_candidate(db.connection(), input)
}

/// One-click dismissal ("just a one-off"): demotes candidate and suppresses re-promotion for 90d.
pub(crate) fn dismiss_candidate(
    core: &Core,
    store_key: &str,
    org_id: Option<&str>,
    candidate_id: &str,
    now_ms: u64,
) -> Result<RuleCandidate, String> {
    verify_org_partition(store_key, org_id)?;
    let db = core.memory().db.locked();
    dismiss_candidate_as_one_off(db.connection(), store_key, candidate_id, now_ms)
}

/// Lists active memory graph edges (`supersedes`, `contradicts`, `refines`, `derived_from`, `supports`).
pub(crate) fn list_edges(
    core: &Core,
    store_key: &str,
    org_id: Option<&str>,
) -> Result<Vec<MemoryEdge>, String> {
    verify_org_partition(store_key, org_id)?;
    let db = core.memory().db.locked();
    list_edges_for_store(db.connection(), store_key, true)
        .map_err(|e| format!("failed to list memory edges: {e}"))
}

/// Non-blocking idle trigger called from `memory::check::settle`.
pub(crate) fn maybe_schedule_idle_dream(core: &Arc<Core>, now_ms: u64) {
    let safety = swarm_safety::summary(core);
    if safety.frozen
        || safety.active_workers > 0
        || safety.memory_pressure != MemoryPressureLevel::Normal
    {
        return;
    }
    // Skip silently if no model provider is connected on this host.
    let has_provider = core
        .workspaces()
        .providers()
        .is_some_and(|p| !p.connected().is_empty());
    if !has_provider {
        return;
    }

    let due_store: Option<(String, Option<String>)> = {
        let state = core.memory().state.locked();
        let db = core.memory().db.locked();
        let conn = db.connection();
        let _ = recover_stale_dream_runs(conn, now_ms);
        state
            .held
            .values()
            .filter(|held| state.in_use(held))
            .find_map(|held| {
                if has_active_dream_run(conn, &held.key).unwrap_or(true) {
                    return None;
                }
                if monthly_cost_usd(conn, &held.key, now_ms).unwrap_or(MONTHLY_COST_CAP_USD)
                    >= MONTHLY_COST_CAP_USD
                {
                    return None;
                }
                if let Ok(Some(last)) = latest_dream_run(conn, &held.key) {
                    if now_ms.saturating_sub(last.started_at) < DREAM_INTERVAL_MS {
                        return None;
                    }
                }
                let ready = list_candidates_for_store(
                    conn,
                    &held.key,
                    ConfidenceTier::T2SoftStanding as u8,
                    now_ms,
                    1,
                )
                .ok()?;
                if ready.is_empty() {
                    return None;
                }
                Some((held.key.clone(), org_id_for_store_key(&held.key)))
            })
    };

    let Some((store_key, org_id)) = due_store else {
        return;
    };
    let core = core.clone();
    tokio::spawn(async move {
        let backend = ProviderDreamBackend::new(core.clone(), reqwest::Client::new());
        let remine = super::sources::SourceReMineHook::new(core.clone());
        let hooks: [&dyn DreamReMineHook; 1] = [&remine];
        let req = DreamRequest {
            store_key,
            org_id,
            manual: false,
            new_runs_since_last: MIN_NEW_RUNS_FOR_DREAM,
            new_updates_since_last: 0,
            trigger_reason: Some("idle_scheduled".to_owned()),
        };
        let _ = run_dream_pass(&core, req, &backend, &hooks, now_ms).await;
    });
}

/// Connected-provider Dreaming backend reusing Sikemux's `Providers` registry.
pub(crate) struct ProviderDreamBackend {
    core: Arc<Core>,
    http: reqwest::Client,
}

#[derive(Clone)]
enum ResolvedDreamEndpoint {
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

impl ProviderDreamBackend {
    pub(crate) fn new(core: Arc<Core>, http: reqwest::Client) -> Self {
        Self { core, http }
    }

    async fn resolve_endpoint(&self) -> Result<ResolvedDreamEndpoint, String> {
        let core = self.core.clone();
        tokio::task::spawn_blocking(move || {
            let Some(providers) = core.workspaces().providers() else {
                return Err("no model provider registry available for Dreaming".to_owned());
            };
            resolve_provider(providers)
        })
        .await
        .map_err(|e| format!("provider resolution join error: {e}"))?
    }
}

impl DreamBackend for ProviderDreamBackend {
    fn complete<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<DreamCompletion, String>> + Send + 'a>> {
        Box::pin(async move {
            let endpoint = self.resolve_endpoint().await?;
            match endpoint {
                ResolvedDreamEndpoint::Anthropic {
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
                ResolvedDreamEndpoint::OpenAi {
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

fn resolve_provider(providers: &Providers) -> Result<ResolvedDreamEndpoint, String> {
    if let Some(helper) = providers.helper() {
        if let Some(pid) = helper.provider.as_deref() {
            if let Some(provider) = providers.find(pid) {
                if let Some(ep) = build_endpoint(providers, &provider, helper.model.as_deref()) {
                    return Ok(ep);
                }
            }
        }
    }
    let connected = providers.connected();
    for id in &connected {
        if let Some(provider) = providers.find(id) {
            if let Some(ep) = build_endpoint(providers, &provider, None) {
                return Ok(ep);
            }
        }
    }
    Err("no connected model provider configured for Dreaming".to_owned())
}

fn build_endpoint(
    providers: &Providers,
    provider: &Provider,
    explicit_model: Option<&str>,
) -> Option<ResolvedDreamEndpoint> {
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
        return Some(ResolvedDreamEndpoint::Anthropic {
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
        return Some(ResolvedDreamEndpoint::OpenAi {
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
) -> Result<DreamCompletion, String> {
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
        .map_err(|e| format!("dream anthropic request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("dream anthropic HTTP {}", resp.status()));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("dream anthropic invalid JSON: {e}"))?;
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
    let cached_tokens = payload
        .pointer("/usage/cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = payload
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // Conservative fast-model estimate ($1/M input, $0.10/M cached, $5/M output).
    let cost_usd = (input_tokens as f64 * 1.0e-6)
        + (cached_tokens as f64 * 0.1e-6)
        + (output_tokens as f64 * 5.0e-6);
    Ok(DreamCompletion {
        text,
        input_tokens,
        cached_tokens,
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
) -> Result<DreamCompletion, String> {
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
        .map_err(|e| format!("dream openai request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("dream openai HTTP {}", resp.status()));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("dream openai invalid JSON: {e}"))?;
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
    Ok(DreamCompletion {
        text,
        input_tokens,
        cached_tokens: 0,
        output_tokens,
        cost_usd,
    })
}
