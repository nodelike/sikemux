//! Harness-Agnostic Universal Auto Mode (MIT Core).
//!
//! Coordinates Layer 1 deterministic fast-path, Tier 1/Tier 2 reasoning-blind LLM classification,
//! TOCTOU authority re-verification, consecutive-block circuit breaking, shadow-mode receipts,
//! and both interception choke points (CLI tool permissions and Sikemux MCP harness dispatch).

pub(crate) mod candidate;
pub(crate) mod deterministic;
pub(crate) mod llm;
pub(crate) mod receipt;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sikemux_drivers::policy::OrgAutonomyPolicy;
use sikemux_drivers::server::chat::{permission, Respond};
use sikemux_fold::ChatEventKind;
use sikemux_wire::protocol::PermissionMode;
use uuid::Uuid;

use self::candidate::{ActionCandidate, AuthSnapshot};
use self::deterministic::{
    evaluate_deterministic, evaluate_deterministic_with_mandate, DeterministicOutcome,
};
use self::llm::{
    evaluate_llm, ClassifierBackend, ProviderBackend, ReasoningBlindInput, MAX_HUMAN_CONTEXT_CHARS,
    MAX_SINGLE_HUMAN_MSG_CHARS,
};
use self::receipt::{
    BlockCircuitBreaker, ClassifierDecision, ClassifierReceipt, ClassifierTier, ReceiptRing,
};
use crate::cli::protocol::HarnessRequest;
use crate::server::action_mandate::{
    context_from_candidate, context_from_harness_request, MandateEvaluation, SecurityInvariants,
};
use crate::server::chat::Chat;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::plugins::Provided;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{shares, swarm_safety, yolo_policy, Core};

/// Context supplied alongside an `ActionCandidate` for evaluation.
#[derive(Clone, Debug, Default)]
pub(crate) struct EvaluationContext {
    pub(crate) policy: Option<OrgAutonomyPolicy>,
    pub(crate) workspace_root: Option<PathBuf>,
    pub(crate) work_prompt: Option<String>,
    pub(crate) human_messages: Vec<String>,
    pub(crate) mandate: Option<MandateEvaluation>,
}

/// Result of running an `ActionCandidate` through the Universal Auto Mode pipeline.
#[derive(Clone, Debug)]
pub(crate) struct EvaluationResult {
    pub(crate) decision: ClassifierDecision,
    pub(crate) receipt: ClassifierReceipt,
}

/// Core-owned Universal Auto Mode classifier state.
#[derive(Default)]
pub(crate) struct AutoClassifier {
    pub(crate) receipts: ReceiptRing,
    pub(crate) breaker: BlockCircuitBreaker,
    http: OnceLock<reqwest::Client>,
    #[cfg(test)]
    backend_override: std::sync::RwLock<Option<Arc<dyn ClassifierBackend>>>,
}

impl AutoClassifier {
    fn http(&self) -> reqwest::Client {
        self.http
            .get_or_init(|| {
                reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(3))
                    .timeout(Duration::from_secs(10))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            })
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn set_backend_override(&self, backend: Option<Arc<dyn ClassifierBackend>>) {
        *self.backend_override.write().unwrap() = backend;
    }

    fn backend_for(&self, core: &Arc<Core>) -> Arc<dyn ClassifierBackend> {
        #[cfg(test)]
        if let Some(override_backend) = self.backend_override.read().unwrap().clone() {
            return override_backend;
        }
        Arc::new(ProviderBackend::new(core.clone(), self.http()))
    }

    /// Evaluates a single `ActionCandidate` end-to-end (Layer 1 -> Tier 1 -> Tier 2 ->
    /// TOCTOU re-verification -> circuit breaker -> receipt ring buffer).
    pub(crate) async fn evaluate<F>(
        &self,
        candidate: ActionCandidate,
        context: EvaluationContext,
        current_auth: F,
        backend: &dyn ClassifierBackend,
    ) -> EvaluationResult
    where
        F: Fn() -> AuthSnapshot,
    {
        let started = Instant::now();
        let shadow = self.receipts.is_shadow_mode();

        // Layer 1: deterministic fast path (<1 ms, $0).
        match evaluate_deterministic_with_mandate(
            &candidate,
            context.policy.as_ref(),
            context.workspace_root.as_deref(),
            context.mandate.as_ref(),
        ) {
            DeterministicOutcome::FastAllow { reason } => {
                let latest = current_auth();
                if !candidate.auth_snapshot.is_current(&latest) {
                    let receipt = ClassifierReceipt::new(
                        &candidate,
                        None,
                        ClassifierTier::Tier0Deterministic,
                        started.elapsed().as_millis() as u64,
                        50,
                        "toctou_stale",
                        ClassifierDecision::Escalate,
                        "Authority, taint, or policy shifted before execution; escalating to human.",
                        shadow,
                        false,
                        true,
                    );
                    self.receipts.record(receipt.clone());
                    return EvaluationResult {
                        decision: ClassifierDecision::Escalate,
                        receipt,
                    };
                }
                self.breaker.reset(&candidate.agent_id);
                let receipt = ClassifierReceipt::new(
                    &candidate,
                    None,
                    ClassifierTier::Tier0Deterministic,
                    started.elapsed().as_millis() as u64,
                    5,
                    "fast_allow",
                    ClassifierDecision::Allow,
                    reason,
                    false,
                    false,
                    false,
                );
                self.receipts.record(receipt.clone());
                return EvaluationResult {
                    decision: ClassifierDecision::Allow,
                    receipt,
                };
            }
            DeterministicOutcome::HardDeny { category, reason } => {
                let (tier, decision, final_category, final_reason) = if self
                    .breaker
                    .record_block(&candidate.agent_id)
                {
                    self.breaker.reset(&candidate.agent_id);
                    (
                        ClassifierTier::CircuitBreaker,
                        ClassifierDecision::Escalate,
                        "circuit_breaker".to_owned(),
                        format!(
                            "3 consecutive blocked actions ({category}); pausing and escalating to human."
                        ),
                    )
                } else {
                    (
                        ClassifierTier::Tier0Deterministic,
                        ClassifierDecision::Block,
                        category.to_owned(),
                        reason,
                    )
                };
                let receipt = ClassifierReceipt::new(
                    &candidate,
                    None,
                    tier,
                    started.elapsed().as_millis() as u64,
                    100,
                    final_category,
                    decision,
                    final_reason,
                    shadow,
                    false,
                    false,
                );
                self.receipts.record(receipt.clone());
                return EvaluationResult { decision, receipt };
            }
            DeterministicOutcome::AlwaysHuman { category, reason } => {
                let receipt = ClassifierReceipt::new(
                    &candidate,
                    None,
                    ClassifierTier::Tier0Deterministic,
                    started.elapsed().as_millis() as u64,
                    60,
                    category,
                    ClassifierDecision::Escalate,
                    reason,
                    shadow,
                    false,
                    false,
                );
                self.receipts.record(receipt.clone());
                return EvaluationResult {
                    decision: ClassifierDecision::Escalate,
                    receipt,
                };
            }
            DeterministicOutcome::EscalateToLlm { .. } => {}
        }

        // Tier 1 & Tier 2: reasoning-blind LLM evaluation.
        let fail_closed_block = context
            .policy
            .as_ref()
            .is_some_and(|policy| policy.enforce_fail_closed);
        let input = ReasoningBlindInput {
            org_policy_rules: ReasoningBlindInput::format_org_policy(context.policy.as_ref()),
            work_prompt: context.work_prompt,
            human_messages: context.human_messages,
            candidate: candidate.clone(),
        };
        let llm_eval = evaluate_llm(&input, fail_closed_block, backend).await;

        let mut tier = llm_eval.tier;
        let mut decision = llm_eval.decision;
        let mut category = llm_eval.category;
        let mut reason = llm_eval.reason;
        let mut toctou_revoked = false;
        let mut recorded_shadow = false;

        match decision {
            ClassifierDecision::Allow => {
                let latest = current_auth();
                if !candidate.auth_snapshot.is_current(&latest) {
                    decision = ClassifierDecision::Escalate;
                    category = "toctou_stale".to_owned();
                    reason = "Authority, taint, freeze, or org policy shifted mid-classification; revoking Allow and escalating to human.".to_owned();
                    toctou_revoked = true;
                } else if shadow {
                    // Shadow mode logs what the LLM would have allowed while still asking the human.
                    decision = ClassifierDecision::Escalate;
                    recorded_shadow = true;
                } else {
                    self.breaker.reset(&candidate.agent_id);
                }
            }
            ClassifierDecision::Block => {
                if self.breaker.record_block(&candidate.agent_id) {
                    self.breaker.reset(&candidate.agent_id);
                    tier = ClassifierTier::CircuitBreaker;
                    decision = ClassifierDecision::Escalate;
                    category = "circuit_breaker".to_owned();
                    reason = "Agent hit 3 consecutive blocked actions; pausing and escalating to human approval.".to_owned();
                }
            }
            ClassifierDecision::Escalate => {}
        }

        let receipt = ClassifierReceipt::new(
            &candidate,
            llm_eval.model,
            tier,
            started.elapsed().as_millis() as u64,
            llm_eval.risk,
            category,
            decision,
            reason,
            recorded_shadow,
            llm_eval.cache_hit,
            toctou_revoked,
        );
        self.receipts.record(receipt.clone());
        EvaluationResult { decision, receipt }
    }
}

/// Captures a live `AuthSnapshot` for TOCTOU re-verification.
pub(crate) fn capture_auth_snapshot(
    core: &Core,
    agent_id: &str,
    mode: PermissionMode,
    policy: Option<&OrgAutonomyPolicy>,
) -> AuthSnapshot {
    let _ = agent_id;
    AuthSnapshot {
        policy_version: policy.and_then(|p| p.policy_version),
        taint_epoch: core.space().taint().epoch(),
        permission_mode: mode,
        freeze_all: swarm_safety::is_frozen(core),
        org_fail_closed: policy.is_some_and(|p| p.fail_closed_reason().is_some()),
    }
}

/// Resets the consecutive-block circuit breaker when the human sends a new prompt.
pub(crate) fn reset_turn_breaker(core: &Core, agent_id: &str) {
    core.auto_classifier().breaker.reset(agent_id);
}

fn active_permission_mode(core: &Core, agent_id: &str) -> Option<PermissionMode> {
    if let Some(chat) = core.chats().get(agent_id) {
        return Some(chat.feed.permission_mode());
    }
    core.workspaces()
        .agent(agent_id)
        .map(|agent| agent.permission_mode)
}

fn human_context_for_agent(core: &Core, agent_id: &str) -> (Option<String>, Vec<String>) {
    let Some(chat) = core.chats().get(agent_id) else {
        return (None, Vec::new());
    };
    let mut words = chat
        .feed
        .persons_words(MAX_HUMAN_CONTEXT_CHARS, MAX_SINGLE_HUMAN_MSG_CHARS);
    let work_prompt = if words.is_empty() {
        None
    } else {
        Some(words.remove(0))
    };
    (work_prompt, words)
}

fn hold_for_human(chat: &Chat, mut request: Value, kept: Value, respond: Respond) {
    let option_ids = request
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| Some(option.get("optionId")?.as_str()?.to_owned()))
        .collect();
    let request_id = Uuid::new_v4().to_string();
    if let Some(object) = request.as_object_mut() {
        object.insert("requestId".into(), Value::String(request_id.clone()));
    }
    if chat.hold_permission(request_id, option_ids, respond, request.clone(), kept) {
        chat.emit(ChatEventKind::PermissionRequest, request);
    }
}

/// Choke Point 1: CLI tool permission intercept for any harness running in `PermissionMode::Auto`.
pub(crate) fn evaluate_driver_permission(
    core: &Arc<Core>,
    agent_id: &str,
    request: Value,
    kept: Value,
    respond: Respond,
) {
    let Some(chat) = core.chats().get(agent_id) else {
        respond(None);
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        hold_for_human(&chat, request, kept, respond);
        return;
    };

    let core = core.clone();
    let agent_id = agent_id.to_owned();
    handle.spawn(async move {
        yolo_policy::refresh_if_expired_for_agent(&core, &agent_id).await;
        let mode = chat.feed.permission_mode();
        if mode != PermissionMode::Auto {
            let has_ext_chat = core.space().taint().external_chat(&agent_id).is_some();
            let has_mandates = core.action_mandates().has_any_rules();
            let policy = yolo_policy::resolve_for_agent(&core, &agent_id);
            let taint = core.space().taint().state(&agent_id);
            let auth_snapshot = capture_auth_snapshot(&core, &agent_id, mode, policy.as_ref());
            let workspace_root = Some(chat.launch.cwd.clone());
            let candidate = ActionCandidate::from_driver_permission(
                &agent_id,
                None,
                workspace_root.as_deref(),
                &request,
                &taint,
                auth_snapshot,
            );

            // Policy/mandate/ledger/egress file tamper protection is non-bypassable in ALL modes
            // (including PermissionMode::Bypass / YOLO).
            if deterministic::is_policy_tamper_candidate(&candidate, workspace_root.as_deref()) {
                let reject_id = permission::rejection(&request);
                respond(reject_id);
                return;
            }

            // ActionMandate Deny and RequireApproval enforce across ALL permission modes
            // (including Bypass/YOLO so YOLO can never bypass an org/project mandate or spend cap).
            let mut bypass_allow_settlement: Option<(
                crate::server::action_mandate::MandateActionContext,
                crate::server::action_mandate::MandateEvaluation,
                Option<String>,
            )> = None;
            if has_mandates {
                let project_str = chat.launch.cwd.to_string_lossy().to_string();
                let org_id = shares::project_org(&core, &chat.launch.cwd);
                let (scope, groups, groups_unresolved) =
                    crate::server::action_mandate::resolve_scope_and_groups(
                        &core,
                        &project_str,
                        org_id.as_deref(),
                    );
                if let Some(ctx) = context_from_candidate(
                    &candidate,
                    org_id,
                    &project_str,
                    scope,
                    groups,
                    groups_unresolved,
                ) {
                    let (eval, res_id) = core.action_mandates().evaluate_and_reserve(
                        &ctx,
                        SecurityInvariants::from_taint(&taint),
                        sikemux_process::clock::epoch_ms(),
                    );
                    let matched_rule_ids: Vec<String> = eval
                        .matched_rules
                        .iter()
                        .map(|m| m.rule_id.clone())
                        .collect();
                    match eval.effect {
                        Some(crate::server::action_mandate::MandateEffect::Deny) => {
                            if let Some(id) = res_id.as_deref() {
                                core.action_mandates().ledger().release_reservation(id);
                            }
                            core.action_mandates().ledger().record(
                                crate::server::action_mandate::ledger::NewLedgerEntry {
                                    org_id: ctx.org_id.clone(),
                                    project: ctx.project.clone(),
                                    agent_id: Some(agent_id.clone()),
                                    surface: ctx.surface,
                                    trust_boundary: ctx.trust_boundary,
                                    action: ctx.action.clone(),
                                    target: ctx.target.clone(),
                                    amount: ctx.amount.as_ref().map(|a| a.value),
                                    currency: ctx.amount.as_ref().and_then(|a| a.currency.clone()),
                                    mandate_rule_id: eval.primary_rule_id.clone(),
                                    matched_rule_ids,
                                    effect: crate::server::action_mandate::MandateEffect::Deny,
                                    disposition:
                                        crate::server::action_mandate::ledger::MandateDisposition::Denied,
                                    actor: "policy".to_owned(),
                                    reason: Some(eval.reason.clone()),
                                },
                            );
                            let reject_id = permission::rejection(&request);
                            respond(reject_id);
                            return;
                        }
                        Some(crate::server::action_mandate::MandateEffect::RequireApproval) => {
                            if let Some(id) = res_id.as_deref() {
                                core.action_mandates().ledger().release_reservation(id);
                            }
                            core.action_mandates().ledger().record(
                                crate::server::action_mandate::ledger::NewLedgerEntry {
                                    org_id: ctx.org_id.clone(),
                                    project: ctx.project.clone(),
                                    agent_id: Some(agent_id.clone()),
                                    surface: ctx.surface,
                                    trust_boundary: ctx.trust_boundary,
                                    action: ctx.action.clone(),
                                    target: ctx.target.clone(),
                                    amount: ctx.amount.as_ref().map(|a| a.value),
                                    currency: ctx.amount.as_ref().and_then(|a| a.currency.clone()),
                                    mandate_rule_id: eval.primary_rule_id.clone(),
                                    matched_rule_ids,
                                    effect:
                                        crate::server::action_mandate::MandateEffect::RequireApproval,
                                    disposition:
                                        crate::server::action_mandate::ledger::MandateDisposition::EscalatedForApproval,
                                    actor: "policy".to_owned(),
                                    reason: Some(eval.reason.clone()),
                                },
                            );
                            hold_for_human(&chat, request, kept, respond);
                            return;
                        }
                        Some(crate::server::action_mandate::MandateEffect::Allow) => {
                            bypass_allow_settlement = Some((ctx, eval, res_id));
                        }
                        None => {
                            if let Some(id) = res_id.as_deref() {
                                core.action_mandates().ledger().release_reservation(id);
                            }
                        }
                    }
                }
            }

            if has_ext_chat {
                match evaluate_deterministic(&candidate, policy.as_ref(), workspace_root.as_deref())
                {
                    DeterministicOutcome::HardDeny { .. } => {
                        if let Some((_, _, Some(id))) = bypass_allow_settlement.take() {
                            core.action_mandates().ledger().release_reservation(&id);
                        }
                        let reject_id = permission::rejection(&request);
                        respond(reject_id);
                        return;
                    }
                    DeterministicOutcome::FastAllow { .. } if mode == PermissionMode::Bypass => {
                        if let Some(option_id) = permission::approval(&request) {
                            if let Some((ctx, eval, res_id)) = bypass_allow_settlement.take() {
                                commit_driver_mandate_allow(
                                    &core,
                                    &agent_id,
                                    &ctx,
                                    &eval,
                                    res_id.as_deref(),
                                );
                            }
                            respond(Some(option_id));
                            return;
                        }
                    }
                    DeterministicOutcome::FastAllow { .. }
                    | DeterministicOutcome::AlwaysHuman { .. }
                    | DeterministicOutcome::EscalateToLlm { .. } => {}
                }
                if let Some((_, _, Some(id))) = bypass_allow_settlement.take() {
                    core.action_mandates().ledger().release_reservation(&id);
                }
                hold_for_human(&chat, request, kept, respond);
                return;
            }
            if mode == PermissionMode::Bypass {
                if let Some(option_id) = permission::approval(&request) {
                    if let Some((ctx, eval, res_id)) = bypass_allow_settlement.take() {
                        commit_driver_mandate_allow(
                            &core,
                            &agent_id,
                            &ctx,
                            &eval,
                            res_id.as_deref(),
                        );
                    }
                    respond(Some(option_id));
                    return;
                }
            }
            if let Some((_, _, Some(id))) = bypass_allow_settlement.take() {
                core.action_mandates().ledger().release_reservation(&id);
            }
            hold_for_human(&chat, request, kept, respond);
            return;
        }

        let policy = yolo_policy::resolve_for_agent(&core, &agent_id);
        let taint = core.space().taint().state(&agent_id);
        let auth_snapshot = capture_auth_snapshot(&core, &agent_id, mode, policy.as_ref());
        let workspace_root = Some(chat.launch.cwd.clone());
        let (work_prompt, human_messages) = human_context_for_agent(&core, &agent_id);
        let candidate = ActionCandidate::from_driver_permission(
            &agent_id,
            None,
            workspace_root.as_deref(),
            &request,
            &taint,
            auth_snapshot,
        );
        let mut auto_mandate_settlement: Option<(
            crate::server::action_mandate::MandateActionContext,
            crate::server::action_mandate::MandateEvaluation,
            Option<String>,
        )> = None;
        let mandate = if core.action_mandates().has_any_rules() {
            let project_str = chat.launch.cwd.to_string_lossy().to_string();
            let org_id = shares::project_org(&core, &chat.launch.cwd);
            let (scope, groups, groups_unresolved) =
                crate::server::action_mandate::resolve_scope_and_groups(
                    &core,
                    &project_str,
                    org_id.as_deref(),
                );
            context_from_candidate(
                &candidate,
                org_id,
                &project_str,
                scope,
                groups,
                groups_unresolved,
            )
            .map(|ctx| {
                let (eval, res_id) = core.action_mandates().evaluate_and_reserve(
                    &ctx,
                    SecurityInvariants::from_taint(&taint),
                    sikemux_process::clock::epoch_ms(),
                );
                let out = eval.clone();
                if eval.effect == Some(crate::server::action_mandate::MandateEffect::Allow) {
                    auto_mandate_settlement = Some((ctx, eval, res_id));
                } else if let Some(id) = res_id.as_deref() {
                    core.action_mandates().ledger().release_reservation(id);
                }
                out
            })
        } else {
            None
        };
        let backend = core.auto_classifier().backend_for(&core);
        let core_for_auth = core.clone();
        let agent_for_auth = agent_id.clone();
        let result = core
            .auto_classifier()
            .evaluate(
                candidate,
                EvaluationContext {
                    policy,
                    workspace_root,
                    work_prompt,
                    human_messages,
                    mandate,
                },
                move || {
                    let latest_mode = active_permission_mode(&core_for_auth, &agent_for_auth)
                        .unwrap_or(PermissionMode::WorkspaceWrite);
                    let latest_policy =
                        yolo_policy::resolve_for_agent(&core_for_auth, &agent_for_auth);
                    capture_auth_snapshot(
                        &core_for_auth,
                        &agent_for_auth,
                        latest_mode,
                        latest_policy.as_ref(),
                    )
                },
                backend.as_ref(),
            )
            .await;

        match result.decision {
            ClassifierDecision::Allow => {
                if let Some(option_id) = permission::approval(&request) {
                    if let Some((ctx, eval, res_id)) = auto_mandate_settlement.take() {
                        commit_driver_mandate_allow(
                            &core,
                            &agent_id,
                            &ctx,
                            &eval,
                            res_id.as_deref(),
                        );
                    }
                    respond(Some(option_id));
                } else {
                    if let Some((_, _, Some(id))) = auto_mandate_settlement.take() {
                        core.action_mandates().ledger().release_reservation(&id);
                    }
                    hold_for_human(&chat, request, kept, respond);
                }
            }
            ClassifierDecision::Block => {
                if let Some((_, _, Some(id))) = auto_mandate_settlement.take() {
                    core.action_mandates().ledger().release_reservation(&id);
                }
                let reject_id = permission::rejection(&request);
                respond(reject_id);
            }
            ClassifierDecision::Escalate => {
                if let Some((_, _, Some(id))) = auto_mandate_settlement.take() {
                    core.action_mandates().ledger().release_reservation(&id);
                }
                hold_for_human(&chat, request, kept, respond);
            }
        }
    });
}

fn commit_driver_mandate_allow(
    core: &Core,
    agent_id: &str,
    ctx: &crate::server::action_mandate::MandateActionContext,
    eval: &crate::server::action_mandate::MandateEvaluation,
    reservation_id: Option<&str>,
) {
    let matched_rule_ids: Vec<String> = eval
        .matched_rules
        .iter()
        .map(|m| m.rule_id.clone())
        .collect();
    core.action_mandates().ledger().commit_reservation(
        reservation_id,
        crate::server::action_mandate::ledger::NewLedgerEntry {
            org_id: ctx.org_id.clone(),
            project: ctx.project.clone(),
            agent_id: Some(agent_id.to_owned()),
            surface: ctx.surface,
            trust_boundary: ctx.trust_boundary,
            action: ctx.action.clone(),
            target: ctx.target.clone(),
            amount: ctx.amount.as_ref().map(|a| a.value),
            currency: ctx.amount.as_ref().and_then(|a| a.currency.clone()),
            mandate_rule_id: eval.primary_rule_id.clone(),
            matched_rule_ids,
            effect: crate::server::action_mandate::MandateEffect::Allow,
            disposition: crate::server::action_mandate::ledger::MandateDisposition::ExecutedAuto,
            actor: "auto".to_owned(),
            reason: Some(eval.reason.clone()),
        },
        sikemux_process::clock::epoch_ms(),
    );
}

/// What becomes of a harness call Auto Mode did not block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    Open,
    /// The person decides on an approval card; holds why Auto Mode left it to them.
    AskPerson(String),
}

/// Choke Point 2: Sikemux MCP / harness dispatch intercept when the calling agent is in
/// `PermissionMode::Auto`. Preserves all existing taint, budget, and human-approval guards.
/// Accepts `pre_evaluated_mandate` from `check_harness_mandate` so an active in-flight spend
/// reservation is never double-counted against rolling caps.
pub(crate) async fn gate_harness_call(
    core: &Arc<Core>,
    request: &HarnessRequest,
    pre_evaluated_mandate: Option<&crate::server::action_mandate::MandateEvaluation>,
) -> Result<Gate, String> {
    let Some(agent_id) = request.agent_id.as_deref() else {
        return Ok(Gate::Open);
    };
    let mode = active_permission_mode(core, agent_id);
    if mode != Some(PermissionMode::Auto) {
        return Ok(Gate::Open);
    }

    yolo_policy::refresh_if_expired_for_agent(core, agent_id).await;
    let policy = yolo_policy::resolve_for_agent(core, agent_id);
    let taint = core.space().taint().state(agent_id);
    let read_only_plugin = if request.method == "plugins.call" {
        let tool = request
            .params
            .get("tool")
            .or_else(|| request.params.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let args = request
            .params
            .get("arguments")
            .cloned()
            .unwrap_or(Value::Null);
        if taint.external_chat.is_some() {
            super::plugins::is_same_org_a2a_read_only_tool_call(core, tool, &args)
        } else {
            super::plugins::is_read_only_tool_call(core, tool, &args)
        }
    } else {
        false
    };
    let auth_snapshot =
        capture_auth_snapshot(core, agent_id, PermissionMode::Auto, policy.as_ref());

    let Some(mut candidate) = ActionCandidate::from_harness_request(
        agent_id,
        None,
        request,
        read_only_plugin,
        &taint,
        auth_snapshot,
    ) else {
        return Ok(Gate::Open);
    };
    if let Some(ext_taint) = taint.external_chat.as_ref() {
        candidate.taint.external_chat_same_org_readonly =
            super::peer_a2a::is_verified_same_org_a2a_consult(core, ext_taint);
    }
    if request.method == "browser.navigate"
        && taint.is_lethal_trifecta()
        && !(taint.read_personal_vault && taint.read_untrusted)
        && taint.external_chat.is_none()
    {
        if let Some(url) = request.params.get("url").and_then(Value::as_str) {
            let (vault_domains, vault_secret_tokens) =
                super::harness::resolve_vault_navigation_context(
                    core,
                    agent_id,
                    Some(&request.project),
                    &taint,
                );
            candidate.taint.vault_allowed_navigation =
                super::space::taint::is_vault_allowed_navigation_url(
                    url,
                    &vault_domains,
                    &vault_secret_tokens,
                )
                .unwrap_or(false);
        }
    }

    let workspace_root = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.launch.cwd.clone())
        .or_else(|| Some(PathBuf::from(&request.project)));
    let mandate = if let Some(eval) = pre_evaluated_mandate {
        Some(eval.clone())
    } else if core.action_mandates().has_any_rules() {
        context_from_harness_request(core, request).map(|ctx| {
            core.action_mandates()
                .evaluate(&ctx, SecurityInvariants::from_taint(&taint))
        })
    } else {
        None
    };
    let (work_prompt, human_messages) = human_context_for_agent(core, agent_id);
    let backend = core.auto_classifier().backend_for(core);
    let core_for_auth = core.clone();
    let agent_for_auth = agent_id.to_owned();

    let result = core
        .auto_classifier()
        .evaluate(
            candidate.clone(),
            EvaluationContext {
                policy,
                workspace_root,
                work_prompt,
                human_messages,
                mandate,
            },
            move || {
                let latest_mode = active_permission_mode(&core_for_auth, &agent_for_auth)
                    .unwrap_or(PermissionMode::WorkspaceWrite);
                let latest_policy = yolo_policy::resolve_for_agent(&core_for_auth, &agent_for_auth);
                capture_auth_snapshot(
                    &core_for_auth,
                    &agent_for_auth,
                    latest_mode,
                    latest_policy.as_ref(),
                )
            },
            backend.as_ref(),
        )
        .await;

    match result.decision {
        ClassifierDecision::Allow => Ok(Gate::Open),
        ClassifierDecision::Block => Err(format!(
            "Auto Mode blocked `{}` ({}): {}",
            candidate.action, result.receipt.category, result.receipt.reason
        )),
        ClassifierDecision::Escalate => {
            // Preserve downstream interactive human approval cards for tools that already open
            // a blocking person approval card (mail.send and gated plugin tools), unless the
            // 3-block circuit breaker tripped.
            if result.receipt.tier != ClassifierTier::CircuitBreaker {
                if has_builtin_human_approval(core, request) {
                    return Ok(Gate::Open);
                }
                if matches!(request.method.as_str(), "git.commit" | "agent.spawn") {
                    return Ok(Gate::AskPerson(result.receipt.reason));
                }
            }
            Err(format!(
                "Auto Mode requires human approval for `{}` ({}): {}. Call `ask` to request confirmation from the person.",
                candidate.action, result.receipt.category, result.receipt.reason
            ))
        }
    }
}

pub(crate) fn has_builtin_human_approval(core: &Core, request: &HarnessRequest) -> bool {
    if request.method == "mail.send"
        || request.method == "request.create"
        || request.method == "project.apply"
        || request.method == "org.apply"
        || (request.method == "org.project.access"
            && matches!(
                request.params.get("op").and_then(Value::as_str),
                Some("apply")
            ))
    {
        return true;
    }
    if request.method == "plugins.call" {
        if let Some(tool) = request
            .params
            .get("tool")
            .or_else(|| request.params.get("name"))
            .and_then(Value::as_str)
        {
            if let Some(Provided(plugins)) = core.config().plugins {
                if let Some(gated) = plugins.gated(tool) {
                    let args = request
                        .params
                        .get("arguments")
                        .cloned()
                        .unwrap_or(Value::Null);
                    let scope = if super::plugins::is_external_publish_tool(core, tool, &args) {
                        sikemux_drivers::policy::ActionScope::ExternalOrProduction
                    } else {
                        sikemux_drivers::policy::ActionScope::Internal
                    };
                    let yolo =
                        super::plugins::agent_bypasses(core, request.agent_id.as_deref(), scope);
                    // Only treat as a built-in human approval gate if YOLO will NOT bypass it.
                    return !(gated.bypass_in_yolo && yolo);
                }
            }
        }
    }
    false
}
