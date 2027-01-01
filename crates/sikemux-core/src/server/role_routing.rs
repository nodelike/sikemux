//! Core-driven semantic role routing and cross-lab quota failover for `agent_spawn`.

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_view::playbook::{RoleCandidate, RoleRoute};

use crate::agent_accounts::status::AgentStatus;
use crate::agent_accounts::{by_hand, unpaid, usage, BUILT_IN};
use crate::server::agent_accounts::Placing;
use crate::server::board_above::AutoWorker;
use crate::server::workspace::{still_there, Launcher, LauncherId};
use crate::server::workspace_state::WorkspaceParts;

use super::Core;

#[derive(Clone, Copy)]
pub(crate) struct RoleRequest<'a> {
    pub project: &'a str,
    pub cwd: &'a Path,
    pub role: &'a str,
    pub lead_cli: Option<&'a str>,
    pub explicit_cli: Option<&'a str>,
    pub explicit_model: Option<&'a str>,
    pub explicit_effort: Option<&'a str>,
    pub explicit_provider: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedRole {
    pub role: String,
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub provider: Option<String>,
    pub routed_because: String,
    pub failover_from: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlacementPlan {
    pub role: Option<String>,
    pub candidates: Vec<RoleCandidate>,
    pub strict_cli: bool,
}

pub(crate) fn canonical_role(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Maps capability tags, org-agnostic tiers, and legacy software aliases onto one of the five
/// built-in routing tiers. Custom/freeform org roles return `None` and fall back to `"deep"`.
pub(crate) fn capability_tier(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "deep" | "systems-deep" | "analysis" | "strategy" | "planning" | "finance" | "legal"
        | "ops" | "operations" | "sales" | "marketing" | "product" | "research" | "writing"
        | "write" | "docs" | "copy" | "writeup" | "write-up" | "engineering" | "code" | "eng"
        | "build" | "backend" | "frontend" => Some("deep"),
        "visual" | "visual-craft" | "creative" | "brand" | "slides" | "deck" | "design" | "ui"
        | "ux" | "mockup" => Some("visual"),
        "verify" | "independent-grade" | "audit" | "compliance" | "fact-check" | "factcheck"
        | "check" | "review" | "reviewer" | "qa" | "grade" | "grader" => Some("verify"),
        "fast" | "fast-execution" | "summarize" | "classify" | "intake" | "support" | "triage"
        | "light" | "quick" => Some("fast"),
        "leaf" | "sweep" | "shard" | "research-leaf" | "scout" | "explore" | "read-only"
        | "readonly" | "read_only" => Some("leaf"),
        _ => None,
    }
}

/// Whether `role` indicates a lightweight / non-build task for host placement.
pub(crate) fn is_light_role(role: Option<&str>) -> bool {
    let Some(raw) = role else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "fast"
            | "fast-execution"
            | "summarize"
            | "classify"
            | "intake"
            | "support"
            | "triage"
            | "light"
            | "quick"
            | "leaf"
            | "sweep"
            | "shard"
            | "research-leaf"
            | "read-only"
            | "readonly"
            | "read_only"
            | "research"
            | "analysis"
            | "strategy"
            | "planning"
            | "finance"
            | "legal"
            | "sales"
            | "marketing"
            | "compliance"
            | "fact-check"
            | "factcheck"
            | "writing"
            | "write"
            | "docs"
            | "copy"
            | "scout"
            | "audit"
            | "explore"
    )
}

fn find_route<'a>(
    routes: &'a [RoleRoute],
    raw_role: &str,
) -> Result<(String, &'a RoleRoute), String> {
    let requested = canonical_role(raw_role);
    if requested.is_empty() {
        return Err("role must not be empty".to_owned());
    }
    if let Some(exact) = routes.iter().find(|route| route.role == requested) {
        return Ok((requested, exact));
    }
    if let Some(tier) = capability_tier(&requested) {
        if let Some(matched) = routes.iter().find(|route| route.role == tier) {
            return Ok((requested, matched));
        }
    }
    let fallback = routes
        .iter()
        .find(|route| route.role == "deep")
        .or_else(|| routes.first())
        .ok_or_else(|| format!("role \"{raw_role}\" has no routing tier configured"))?;
    Ok((requested, fallback))
}

fn candidate(cli: &str, model: Option<&str>, effort: Option<&str>) -> RoleCandidate {
    RoleCandidate {
        cli: cli.to_owned(),
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        provider: None,
    }
}

fn provider_candidate(
    core: &Core,
    cwd: &Path,
    launchers: &[Launcher],
    provider: &super::model_providers::OnHand,
    preferred_model: Option<String>,
) -> Option<RoleCandidate> {
    let model = preferred_model.or_else(|| provider.models.first().cloned());
    if super::org_routes::refused(core, cwd, Some(&provider.id), model.as_deref()).is_some() {
        return None;
    }
    let cli = provider
        .agents
        .iter()
        .find(|agent| {
            super::exec_policy::allows_cli_provider(core, cwd, agent)
                && launchers
                    .iter()
                    .any(|launcher| launcher.agent.provider == agent.as_str())
        })?
        .clone();
    Some(RoleCandidate {
        cli,
        model,
        effort: None,
        provider: Some(provider.id.clone()),
    })
}

fn cheap_api_rank(provider: &super::model_providers::OnHand) -> Option<usize> {
    const CHEAP_API_ORDER: &[&str] = &[
        "gemini",
        "deepseek",
        "groq",
        "cerebras",
        "minimax",
        "minimax-cn",
        "alibaba-token-plan",
        "alibaba-token-plan-cn",
        "openrouter",
        "mistral",
        "xiaomi-token-plan",
        "xiaomi-token-plan-eu",
        "xiaomi-token-plan-cn",
        "xiaomi",
        "zai",
        "zai-cn",
    ];
    let id = provider.id.to_ascii_lowercase();
    if let Some(pos) = CHEAP_API_ORDER.iter().position(|known| *known == id) {
        return Some(pos);
    }
    let looks_cheap_model = provider.models.iter().any(|model| {
        let lower = model.to_ascii_lowercase();
        lower.contains("flash")
            || lower.contains("haiku")
            || lower.contains("mini")
            || lower.contains("lite")
            || lower.contains("nano")
    });
    looks_cheap_model.then_some(CHEAP_API_ORDER.len())
}

fn preferred_cheap_model(provider: &super::model_providers::OnHand) -> Option<String> {
    provider
        .models
        .iter()
        .find(|model| {
            let lower = model.to_ascii_lowercase();
            lower.contains("flash")
                || lower.contains("haiku")
                || lower.contains("mini")
                || lower.contains("lite")
        })
        .cloned()
        .or_else(|| provider.models.first().cloned())
}

fn leaf_chain(core: &Core, cwd: &Path) -> Vec<RoleCandidate> {
    let launchers = core.workspaces().chat_launchers();
    let on_hand = super::model_providers::on_hand(core, cwd);
    leaf_chain_from(core, cwd, &launchers, &on_hand)
}

fn leaf_chain_from(
    core: &Core,
    cwd: &Path,
    launchers: &[Launcher],
    on_hand: &[super::model_providers::OnHand],
) -> Vec<RoleCandidate> {
    let mut chain = Vec::new();

    // 1. Local runners first (oMLX ahead of other local runners) for zero-cost read-only sweeps.
    let mut locals: Vec<_> = on_hand
        .iter()
        .filter(|provider| provider.kind == crate::launch::providers::Kind::Local)
        .collect();
    sikemux_base::sort::by_key(&mut locals, |provider| {
        let lower = provider.id.to_ascii_lowercase();
        if lower == "omlx" || lower.contains("omlx") {
            0_u8
        } else {
            1_u8
        }
    });
    for provider in locals {
        if let Some(item) = provider_candidate(core, cwd, launchers, provider, None) {
            chain.push(item);
        }
    }

    // 2. Fast subscription models (Flash if advertised by Antigravity, then Claude Haiku).
    if let Some(picker) = super::chat::models_of(core, "antigravity") {
        if let Some(flash) = picker.choices.iter().find(|choice| {
            let value = choice.value.to_ascii_lowercase();
            let label = choice.label.to_ascii_lowercase();
            (value.contains("flash") || label.contains("flash"))
                && !value.contains("pro")
                && !value.contains("ultra")
        }) {
            chain.push(candidate("antigravity", Some(&flash.value), Some("low")));
        }
    }
    chain.push(candidate("claude", Some("haiku"), Some("low")));

    // 3. Connected cheap API providers (Gemini, DeepSeek, Groq, MiniMax, etc.).
    let mut cheap_apis: Vec<_> = on_hand
        .iter()
        .filter(|provider| provider.kind != crate::launch::providers::Kind::Local)
        .filter_map(|provider| Some((cheap_api_rank(provider)?, provider)))
        .collect();
    sikemux_base::sort::by_key(&mut cheap_apis, |(rank, _)| *rank);
    for (_, provider) in cheap_apis {
        let model = preferred_cheap_model(provider);
        if let Some(item) = provider_candidate(core, cwd, launchers, provider, model) {
            chain.push(item);
        }
    }

    // 4. Safe low-effort fallbacks so `role: "leaf"` always resolves on any signed-in host.
    chain.push(candidate("claude", Some("sonnet"), Some("low")));
    chain.push(candidate("antigravity", Some("gemini-4-neon"), Some("low")));
    chain.push(candidate("codex", None, Some("low")));
    chain
}

fn default_routes(core: &Core, cwd: &Path, lead_cli: Option<&str>) -> Vec<RoleRoute> {
    let neon = || candidate("antigravity", Some("gemini-4-neon"), Some("high"));
    let neon_med = || candidate("antigravity", Some("gemini-4-neon"), Some("medium"));
    let opus = || candidate("claude", Some("default"), Some("medium"));
    let fable = || candidate("claude", Some("fable"), Some("xhigh"));
    let sonnet = || candidate("claude", Some("sonnet"), Some("low"));
    let codex = || candidate("codex", None, None);

    let verify_chain = match lead_cli {
        Some("antigravity") => vec![opus(), codex(), neon()],
        Some("claude") => vec![neon(), codex(), opus()],
        Some("codex") => vec![opus(), neon(), codex()],
        _ => vec![opus(), neon(), codex()],
    };

    vec![
        RoleRoute {
            role: "deep".to_owned(),
            chain: vec![neon(), opus(), codex()],
            custom: false,
        },
        RoleRoute {
            role: "visual".to_owned(),
            chain: vec![fable(), opus(), neon()],
            custom: false,
        },
        RoleRoute {
            role: "verify".to_owned(),
            chain: verify_chain,
            custom: false,
        },
        RoleRoute {
            role: "fast".to_owned(),
            chain: vec![neon_med(), sonnet(), codex()],
            custom: false,
        },
        RoleRoute {
            role: "leaf".to_owned(),
            chain: leaf_chain(core, cwd),
            custom: false,
        },
    ]
}

fn routes_for_in(core: &Core, project: &str, cwd: &Path, lead_cli: Option<&str>) -> Vec<RoleRoute> {
    let mut routes = default_routes(core, cwd, lead_cli);
    let overrides = super::board::settings_of(core, project).role_routes;
    for mut custom in overrides {
        let role = canonical_role(&custom.role);
        if role.is_empty() || custom.chain.is_empty() {
            continue;
        }
        custom.role = role;
        custom.custom = true;
        if let Some(existing) = routes.iter_mut().find(|route| route.role == custom.role) {
            *existing = custom;
        } else {
            routes.push(custom);
        }
    }
    routes
}

pub(crate) fn routes_for(core: &Core, project: &str, lead_cli: Option<&str>) -> Vec<RoleRoute> {
    let project_path = core.workspaces().project_path(project).ok();
    let cwd = project_path.as_deref().unwrap_or_else(|| Path::new(""));
    routes_for_in(core, project, cwd, lead_cli)
}

pub(crate) fn format_candidate(candidate: &RoleCandidate) -> String {
    let mut label = candidate.cli.clone();
    if let Some(model) = candidate.model.as_deref() {
        label.push('/');
        label.push_str(model);
    }
    if let Some(effort) = candidate.effort.as_deref() {
        label.push('(');
        label.push_str(effort);
        label.push(')');
    }
    if let Some(provider) = candidate.provider.as_deref() {
        label.push('@');
        label.push_str(provider);
    }
    label
}

fn launcher_free_plan(launcher: &Launcher) -> bool {
    crate::agent_accounts::is_unpaid_free_plan(
        &launcher.agent.provider,
        launcher.agent.config_path.as_deref(),
        launcher.status.as_ref(),
    )
}

fn launcher_unpaid(launcher: &Launcher) -> bool {
    let config_path = launcher.agent.config_path.as_deref();
    unpaid::is_unpaid(&launcher.agent.provider, config_path)
        || usage::last_reading(&launcher.agent.provider, config_path)
            .is_some_and(|reading| reading.usage.is_subscription_inactive())
}

fn launcher_signed_in(launcher: &Launcher) -> bool {
    if launcher_unpaid(launcher) || launcher_free_plan(launcher) {
        return false;
    }
    match &launcher.status {
        Some(AgentStatus::Ready { .. }) => true,
        None | Some(AgentStatus::Unknown) => usage::last_reading(
            &launcher.agent.provider,
            launcher.agent.config_path.as_deref(),
        )
        .is_some(),
        Some(AgentStatus::Missing | AgentStatus::Broken { .. } | AgentStatus::SignedOut { .. }) => {
            false
        }
    }
}

fn model_available(core: &Core, cli: &str, model: Option<&str>) -> bool {
    let Some(model) = model else {
        return true;
    };
    let Some(picker) = super::chat::models_of(core, cli) else {
        return true;
    };
    let bare = model.split_once('[').map_or(model, |(bare, _)| bare);
    if picker.choices.iter().any(|choice| choice.value == bare) {
        return true;
    }
    let catalog = crate::agent_catalog::agent(cli);
    let in_since = catalog.is_some_and(|agent| {
        agent
            .models_since
            .iter()
            .any(|since| since.model == bare || since.model == model)
    });
    let in_aliases = catalog.is_some_and(|agent| {
        agent.commit_models.contains(&model) || agent.commit_models.contains(&bare)
    });
    in_since || in_aliases
}

fn candidate_unusable_reason(
    core: &Core,
    cwd: &Path,
    launchers: &[Launcher],
    candidate: &RoleCandidate,
) -> Option<&'static str> {
    let cli = candidate.cli.as_str();
    if !super::exec_policy::allows_cli_provider(core, cwd, cli) {
        return Some("blocked by org policy");
    }
    let cli_launchers: Vec<&Launcher> = launchers
        .iter()
        .filter(|launcher| launcher.agent.provider == cli)
        .collect();
    if cli_launchers.is_empty() {
        return Some("not installed");
    }
    if let Some(provider_id) = candidate.provider.as_deref() {
        let on_hand = super::model_providers::on_hand(core, cwd);
        let has_provider = on_hand.iter().any(|provider| {
            provider.id.eq_ignore_ascii_case(provider_id)
                && provider.agents.iter().any(|agent| agent == cli)
        });
        if !has_provider {
            return Some("provider unavailable");
        }
        if super::org_routes::refused(core, cwd, Some(provider_id), candidate.model.as_deref())
            .is_some()
        {
            return Some("blocked by org route");
        }
        return None;
    }

    if !cli_launchers
        .iter()
        .any(|launcher| launcher_signed_in(launcher))
    {
        if cli_launchers
            .iter()
            .any(|launcher| launcher_free_plan(launcher))
        {
            return Some("free plan (no paid subscription)");
        }
        if cli_launchers
            .iter()
            .any(|launcher| launcher_unpaid(launcher))
        {
            return Some("plan unpaid");
        }
        return Some("signed out");
    }
    if !model_available(core, cli, candidate.model.as_deref()) {
        return Some("model unavailable");
    }

    let uses_accounts = crate::agent_catalog::agent(cli).is_some_and(|agent| agent.accounts);
    if !uses_accounts {
        return None;
    }

    let book = core
        .workspaces()
        .accounts()
        .unwrap_or_default()
        .with_built_ins();
    let placing = Placing {
        model: candidate.model.clone(),
        person: false,
        cwd: Some(cwd.to_path_buf()),
    };
    if super::agent_accounts::with_quota(&book, cli, &placing).is_some() {
        return None;
    }
    let has_allowed = book
        .profiles
        .iter()
        .any(|profile| profile.provider == cli && book.allowed_in(cwd, &profile.id));
    if !has_allowed {
        Some("not allowed in project")
    } else {
        Some("out of quota")
    }
}

pub(crate) fn resolve(core: &Core, req: RoleRequest<'_>) -> Result<ResolvedRole, String> {
    let routes = routes_for_in(core, req.project, req.cwd, req.lead_cli);
    let (role, route) = find_route(&routes, req.role)?;

    if let Some(cli) = req.explicit_cli {
        if let Some(reason) =
            super::exec_policy::check_cli_provider(core, req.cwd, cli).denied_reason()
        {
            return Err(reason.to_owned());
        }
        let matched = route
            .chain
            .iter()
            .find(|candidate| candidate.cli.eq_ignore_ascii_case(cli));
        let model = req
            .explicit_model
            .map(str::to_owned)
            .or_else(|| matched.and_then(|candidate| candidate.model.clone()));
        let effort = req
            .explicit_effort
            .map(str::to_owned)
            .or_else(|| matched.and_then(|candidate| candidate.effort.clone()));
        let provider = req
            .explicit_provider
            .map(str::to_owned)
            .or_else(|| matched.and_then(|candidate| candidate.provider.clone()));
        return Ok(ResolvedRole {
            routed_because: format!("role {role} with explicit cli {cli}"),
            role,
            cli: cli.to_owned(),
            model,
            effort,
            provider,
            failover_from: None,
        });
    }

    let launchers = core.workspaces().chat_launchers();
    let mut skipped: Vec<(String, &'static str)> = Vec::new();
    for (index, candidate) in route.chain.iter().enumerate() {
        let mut effective = candidate.clone();
        if let Some(model) = req.explicit_model {
            effective.model = Some(model.to_owned());
        }
        if let Some(effort) = req.explicit_effort {
            effective.effort = Some(effort.to_owned());
        }
        if let Some(provider) = req.explicit_provider {
            effective.provider = Some(provider.to_owned());
        }
        if let Some(reason) = candidate_unusable_reason(core, req.cwd, &launchers, &effective) {
            skipped.push((format_candidate(&effective), reason));
            continue;
        }
        let chosen_label = format_candidate(&effective);
        let (routed_because, failover_from) = if index == 0 {
            (format!("role {role} -> {chosen_label}"), None)
        } else if let Some((primary, reason)) = skipped.first() {
            (
                format!("role {role} failed over from {primary} ({reason}) -> {chosen_label}"),
                Some(primary.clone()),
            )
        } else {
            (format!("role {role} -> {chosen_label}"), None)
        };
        return Ok(ResolvedRole {
            role,
            cli: effective.cli,
            model: effective.model,
            effort: effective.effort,
            provider: effective.provider,
            routed_because,
            failover_from,
        });
    }

    let detail = skipped
        .iter()
        .map(|(label, reason)| format!("{label} ({reason})"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "role \"{role}\" has no available candidate here: {detail}"
    ))
}

fn candidate_recognizes_model(core: &Core, cli: &str, model: &str) -> bool {
    let bare = model.split_once('[').map_or(model, |(bare, _)| bare);
    if let Some(picker) = super::chat::models_of(core, cli) {
        if picker.choices.iter().any(|choice| choice.value == bare) {
            return true;
        }
    }
    let catalog = crate::agent_catalog::agent(cli);
    let in_since = catalog.is_some_and(|agent| {
        agent
            .models_since
            .iter()
            .any(|since| since.model == bare || since.model == model)
    });
    let in_aliases = catalog.is_some_and(|agent| {
        agent.commit_models.contains(&model) || agent.commit_models.contains(&bare)
    });
    in_since || in_aliases
}

pub(crate) fn candidates_for_placement(
    core: &Core,
    req: RoleRequest<'_>,
) -> Result<PlacementPlan, String> {
    let routes = routes_for_in(core, req.project, req.cwd, req.lead_cli);
    let (role, route) = find_route(&routes, req.role)?;

    if let Some(cli) = req.explicit_cli {
        if let Some(reason) =
            super::exec_policy::check_cli_provider(core, req.cwd, cli).denied_reason()
        {
            return Err(reason.to_owned());
        }
        let matched = route
            .chain
            .iter()
            .find(|candidate| candidate.cli.eq_ignore_ascii_case(cli));
        let candidate = RoleCandidate {
            cli: cli.to_owned(),
            model: req
                .explicit_model
                .map(str::to_owned)
                .or_else(|| matched.and_then(|item| item.model.clone())),
            effort: req
                .explicit_effort
                .map(str::to_owned)
                .or_else(|| matched.and_then(|item| item.effort.clone())),
            provider: req
                .explicit_provider
                .map(str::to_owned)
                .or_else(|| matched.and_then(|item| item.provider.clone())),
        };
        if let Some(reason) = super::org_routes::refused(
            core,
            req.cwd,
            candidate.provider.as_deref(),
            candidate.model.as_deref(),
        ) {
            return Err(reason);
        }
        return Ok(PlacementPlan {
            role: Some(role),
            candidates: vec![candidate],
            strict_cli: true,
        });
    }

    if route.chain.is_empty() {
        return Err(format!("role \"{role}\" has no candidates configured"));
    }

    let launchers = core.workspaces().chat_launchers();
    let on_hand = super::model_providers::on_hand(core, req.cwd);
    let mut candidates: Vec<RoleCandidate> = route
        .chain
        .iter()
        .filter(|item| super::exec_policy::allows_cli_provider(core, req.cwd, &item.cli))
        .map(|item| {
            let mut effective = item.clone();
            if let Some(model) = req.explicit_model {
                effective.model = Some(model.to_owned());
            }
            if let Some(effort) = req.explicit_effort {
                effective.effort = Some(effort.to_owned());
            }
            if let Some(provider) = req.explicit_provider {
                effective.provider = Some(provider.to_owned());
            }
            effective
        })
        .filter(|effective| {
            if super::org_routes::refused(
                core,
                req.cwd,
                effective.provider.as_deref(),
                effective.model.as_deref(),
            )
            .is_some()
            {
                return false;
            }
            if let Some(provider_id) = effective.provider.as_deref() {
                let installed = launchers
                    .iter()
                    .any(|launcher| launcher.agent.provider == effective.cli);
                let available = on_hand.iter().any(|provider| {
                    provider.id.eq_ignore_ascii_case(provider_id)
                        && provider.agents.iter().any(|agent| agent == &effective.cli)
                });
                if !installed || !available {
                    return false;
                }
            }
            true
        })
        .collect();
    if candidates.is_empty() {
        return Err(format!(
            "role \"{}\" has no candidates permitted by organization policy",
            route.role
        ));
    }

    if let Some(model) = req.explicit_model {
        let recognized: Vec<RoleCandidate> = candidates
            .iter()
            .filter(|item| candidate_recognizes_model(core, &item.cli, model))
            .cloned()
            .collect();
        if !recognized.is_empty() {
            candidates = recognized;
        } else {
            let compatible: Vec<RoleCandidate> = candidates
                .iter()
                .filter(|item| model_available(core, &item.cli, Some(model)))
                .cloned()
                .collect();
            if !compatible.is_empty() {
                candidates = compatible;
            }
        }
    }

    Ok(PlacementPlan {
        role: Some(role),
        candidates,
        strict_cli: false,
    })
}

pub(crate) fn default_placement_plan(
    core: &Core,
    project: &str,
    lead_cli: Option<&str>,
    explicit_cli: Option<&str>,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> Result<PlacementPlan, String> {
    if let Some(cli) = explicit_cli {
        return Ok(PlacementPlan {
            role: None,
            candidates: vec![RoleCandidate {
                cli: cli.to_owned(),
                model: explicit_model.map(str::to_owned),
                effort: explicit_effort.map(str::to_owned),
                provider: None,
            }],
            strict_cli: true,
        });
    }
    let primary_cli = lead_cli
        .ok_or_else(|| "cli must name the agent to start, such as claude or codex".to_owned())?;
    let primary = RoleCandidate {
        cli: primary_cli.to_owned(),
        model: explicit_model.map(str::to_owned),
        effort: explicit_effort.map(str::to_owned),
        provider: None,
    };
    if explicit_model.is_some() {
        return Ok(PlacementPlan {
            role: None,
            candidates: vec![primary],
            strict_cli: true,
        });
    }
    let mut candidates = vec![primary];
    let routes = routes_for(core, project, lead_cli);
    let default_chain = routes
        .iter()
        .find(|route| route.role == "deep")
        .or_else(|| routes.iter().find(|route| route.role == "engineering"))
        .or_else(|| routes.first())
        .map(|route| route.chain.clone());
    if let Some(chain) = default_chain {
        for mut item in chain {
            if item.provider.is_some() {
                continue;
            }
            if candidates
                .iter()
                .any(|seen| seen.cli.eq_ignore_ascii_case(&item.cli))
            {
                continue;
            }
            if let Some(effort) = explicit_effort {
                item.effort = Some(effort.to_owned());
            }
            candidates.push(item);
        }
    }
    Ok(PlacementPlan {
        role: None,
        candidates,
        strict_cli: false,
    })
}

pub(crate) fn resolved_for_host(
    plan: &PlacementPlan,
    host_name: &str,
    picked_index: usize,
    skipped_primary_reason: Option<&str>,
) -> Option<ResolvedRole> {
    let role = plan.role.as_ref()?;
    let picked = plan.candidates.get(picked_index)?;
    let chosen_label = format_candidate(picked);
    let (routed_because, failover_from) = if plan.strict_cli {
        (
            format!("role {role} with explicit cli {}", picked.cli),
            None,
        )
    } else if picked_index == 0 {
        (format!("role {role} -> {chosen_label}"), None)
    } else if let Some(primary) = plan.candidates.first() {
        let primary_label = format_candidate(primary);
        let reason = skipped_primary_reason.unwrap_or("unavailable");
        (
            format!(
                "role {role} failed over from {primary_label} ({reason} on {host_name}) -> {chosen_label}"
            ),
            Some(primary_label),
        )
    } else {
        (format!("role {role} -> {chosen_label}"), None)
    };
    Some(ResolvedRole {
        role: role.clone(),
        cli: picked.cli.clone(),
        model: picked.model.clone(),
        effort: picked.effort.clone(),
        provider: picked.provider.clone(),
        routed_because,
        failover_from,
    })
}

/// Resolves a role for remote placement where the target host runs on its own sign-ins.
pub(crate) fn resolve_for_remote_status(
    core: &Core,
    req: RoleRequest<'_>,
    host_name: &str,
    status: Option<&super::hosts::machine::HostStatus>,
) -> Result<ResolvedRole, String> {
    let plan = candidates_for_placement(core, req)?;
    let role = plan.role.as_deref().unwrap_or(req.role);
    if let Some(status) = status {
        let mut first_skip: Option<String> = None;
        let mut any_remote = false;
        for (index, candidate) in plan.candidates.iter().enumerate() {
            if candidate.provider.is_some() {
                if first_skip.is_none() {
                    first_skip = Some("custom provider is local-only".into());
                }
                continue;
            }
            any_remote = true;
            if status.is_cli_auth_expired(&candidate.cli) {
                if first_skip.is_none() {
                    first_skip = Some("auth expired".into());
                }
                continue;
            }
            match status.cli_room(&candidate.cli) {
                Some(room) if room > 0 => {
                    if let Some(resolved) =
                        resolved_for_host(&plan, host_name, index, first_skip.as_deref())
                    {
                        return Ok(resolved);
                    }
                }
                Some(0) => {
                    if first_skip.is_none() {
                        first_skip = Some("0% room".into());
                    }
                }
                None => {
                    if first_skip.is_none() {
                        first_skip = Some("not signed in".into());
                    }
                }
                Some(_) => {}
            }
        }
        return if !any_remote {
            Err(format!(
                "role \"{role}\" has no remote-eligible candidates for {host_name} (custom providers are local-only)"
            ))
        } else {
            let reason = first_skip
                .as_deref()
                .unwrap_or("no signed-in CLI with quota room");
            Err(format!(
                "role \"{role}\" has no available CLI on {host_name} ({reason})"
            ))
        };
    }
    let Some(first_remote_idx) = plan
        .candidates
        .iter()
        .position(|candidate| candidate.provider.is_none())
    else {
        return Err(format!(
            "role \"{role}\" has no remote-eligible candidates for {host_name} (custom providers are local-only)"
        ));
    };
    let skip_note = (first_remote_idx > 0).then_some("custom provider is local-only");
    resolved_for_host(&plan, host_name, first_remote_idx, skip_note)
        .ok_or_else(|| format!("role \"{role}\" has no remote-eligible candidates configured"))
}

pub(crate) fn chain_clis_for(
    core: &Core,
    project: &str,
    raw_role: &str,
    lead_cli: Option<&str>,
) -> Vec<String> {
    let routes = routes_for(core, project, lead_cli);
    let Ok((_, route)) = find_route(&routes, raw_role) else {
        return Vec::new();
    };
    let mut clis = Vec::new();
    for candidate in &route.chain {
        if !clis.contains(&candidate.cli) {
            clis.push(candidate.cli.clone());
        }
    }
    clis
}

fn cli_available_on_any_peer(core: &Core, cli: &str) -> bool {
    use crate::server::parts::Parts;
    use crate::server::remote_state::RemoteParts;
    core.servers().all_links().into_iter().any(|link| {
        core.hosts().is_connected(&link.id)
            && core.hosts().machines.get(&link.id).is_some_and(|status| {
                !status.is_cli_auth_expired(cli) && status.cli_room(cli).is_some()
            })
    })
}

fn candidate_advertisable(
    core: &Core,
    cwd: &Path,
    launchers: &[Launcher],
    candidate: &RoleCandidate,
) -> bool {
    let cli = candidate.cli.as_str();
    if !super::exec_policy::allows_cli_provider(core, cwd, cli) {
        return false;
    }
    if let Some(provider_id) = candidate.provider.as_deref() {
        let on_hand = super::model_providers::on_hand(core, cwd);
        return on_hand.iter().any(|provider| {
            provider.id.eq_ignore_ascii_case(provider_id)
                && provider.agents.iter().any(|agent| agent == cli)
        }) && super::org_routes::refused(
            core,
            cwd,
            Some(provider_id),
            candidate.model.as_deref(),
        )
        .is_none();
    }
    let locally_ready = launchers
        .iter()
        .any(|launcher| launcher.agent.provider == cli && launcher_signed_in(launcher));
    locally_ready || cli_available_on_any_peer(core, cli)
}

fn advertised_routes(core: &Core, project: &str, cwd: &Path) -> Vec<RoleRoute> {
    let launchers = core.workspaces().chat_launchers();
    routes_for_in(core, project, cwd, None)
        .into_iter()
        .filter_map(|mut route| {
            route
                .chain
                .retain(|candidate| candidate_advertisable(core, cwd, &launchers, candidate));
            (!route.chain.is_empty()).then_some(route)
        })
        .collect()
}

pub(crate) fn summary_text(core: &Core, project: &str, cwd: &Path) -> Option<String> {
    let routes = advertised_routes(core, project, cwd);
    if routes.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(routes.len() + 1);
    lines.push(format!(
        "Pass a capability tier (deep, visual, verify, fast, leaf) or org focus to {} (explicit cli/model/effort always override):",
        sikemux_base::cli::tool_hints::WORKER_SPAWN,
    ));
    for route in routes {
        let chain = route
            .chain
            .iter()
            .map(format_candidate)
            .collect::<Vec<_>>()
            .join(" -> ");
        lines.push(format!("- {}: {chain}", route.role));
    }
    Some(lines.join("\n"))
}

pub(crate) fn summary_json(core: &Core, project: &str, cwd: &Path) -> Vec<Value> {
    advertised_routes(core, project, cwd)
        .into_iter()
        .map(|route| {
            json!({
                "role": route.role,
                "custom": route.custom,
                "chain": route.chain.iter().map(format_candidate).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn launcher_for_profile<'a>(
    startable: &[&'a Launcher],
    cli: &str,
    profile_id: &str,
) -> Option<&'a Launcher> {
    let full = LauncherId::on(cli, profile_id).to_string();
    startable
        .iter()
        .copied()
        .find(|launcher| launcher.id == full)
        .or_else(|| {
            let built_in = format!("{BUILT_IN}{cli}");
            (profile_id == built_in)
                .then(|| {
                    startable
                        .iter()
                        .copied()
                        .find(|launcher| launcher.id == cli)
                })
                .flatten()
        })
}

pub(crate) fn pick_launcher_for_role(
    core: &Core,
    cwd: &Path,
    resolved: &ResolvedRole,
) -> Option<String> {
    let cli = resolved.cli.as_str();
    let launchers = core.workspaces().chat_launchers();
    let startable: Vec<&Launcher> = launchers
        .iter()
        .filter(|launcher| {
            launcher.agent.provider == cli
                && (resolved.provider.is_some()
                    || (!launcher_unpaid(launcher) && !launcher_free_plan(launcher)))
                && launcher.refusal().is_none()
                && still_there(launcher).is_ok()
        })
        .collect();
    if startable.is_empty() {
        return None;
    }
    let book = core.workspaces().accounts().unwrap_or_default();
    let chosen = book.chosen(cli);
    if resolved.provider.is_some() {
        return launcher_for_profile(&startable, cli, &chosen)
            .or_else(|| {
                startable
                    .iter()
                    .copied()
                    .find(|launcher| launcher.id == cli)
            })
            .or_else(|| startable.first().copied())
            .map(|launcher| launcher.id.clone());
    }
    if by_hand(cli) && !book.smart {
        return launcher_for_profile(&startable, cli, &chosen)
            .or_else(|| {
                startable
                    .iter()
                    .copied()
                    .find(|launcher| launcher.id == cli)
            })
            .map(|launcher| launcher.id.clone());
    }
    let placing = Placing {
        model: resolved.model.clone(),
        person: false,
        cwd: Some(cwd.to_path_buf()),
    };
    if book.smart_for(cli) {
        if let Some(placed) = super::agent_accounts::placement(&book, cli, &placing, |profile| {
            launcher_for_profile(&startable, cli, &profile.id).is_some()
        }) {
            if let Some(launcher) = launcher_for_profile(&startable, cli, &placed.id) {
                return Some(launcher.id.clone());
            }
        }
    }
    if let Some(placed) = super::agent_accounts::with_quota(&book, cli, &placing) {
        if let Some(launcher) = launcher_for_profile(&startable, cli, &placed.id) {
            return Some(launcher.id.clone());
        }
    }
    let chosen_allowed = book.allowed_in(cwd, &chosen);
    chosen_allowed
        .then(|| launcher_for_profile(&startable, cli, &chosen))
        .flatten()
        .or_else(|| {
            startable
                .iter()
                .copied()
                .find(|launcher| launcher.id == cli)
        })
        .or_else(|| {
            startable.iter().copied().find(|launcher| {
                let account = LauncherId::parse(&launcher.id)
                    .account
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{BUILT_IN}{cli}"));
                book.allowed_in(cwd, &account)
            })
        })
        .map(|launcher| launcher.id.clone())
}

fn resolve_board_worker_sync(
    core: &Core,
    project: &str,
    cwd: &Path,
    role: &str,
) -> Option<AutoWorker> {
    let resolved = resolve(
        core,
        RoleRequest {
            project,
            cwd,
            role,
            lead_cli: None,
            explicit_cli: None,
            explicit_model: None,
            explicit_effort: None,
            explicit_provider: None,
        },
    )
    .ok()?;
    let launcher = pick_launcher_for_role(core, cwd, &resolved)?;
    let effort = resolved
        .effort
        .as_deref()
        .and_then(|effort| crate::agent_accounts::defaults::clean_effort(&resolved.cli, effort));
    Some(AutoWorker {
        launcher,
        provider: resolved.provider,
        model: resolved.model,
        effort,
    })
}

pub(crate) async fn resolve_board_worker(
    core: &Arc<Core>,
    project: &str,
    cwd: &Path,
    role: &str,
) -> Option<AutoWorker> {
    let book = core.workspaces().accounts().unwrap_or_default();
    let clis = chain_clis_for(core, project, role, None);
    let freshens: Vec<_> = clis
        .into_iter()
        .filter(|cli| book.smart_for(cli))
        .map(|cli| super::agent_accounts::freshen(core.clone(), book.clone(), cli))
        .collect();
    futures_util::future::join_all(freshens).await;
    let core = core.clone();
    let project = project.to_owned();
    let cwd = cwd.to_path_buf();
    let role = role.to_owned();
    super::connection::blocking(move || Ok(resolve_board_worker_sync(&core, &project, &cwd, &role)))
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::providers::Kind;
    use crate::server::model_providers::OnHand;
    use crate::server::ServerCore;

    #[test]
    fn leaf_tier_aliases_and_light_role_classification() {
        for role in [
            "leaf",
            "sweep",
            "shard",
            "research-leaf",
            "scout",
            "explore",
            "read-only",
            "readonly",
        ] {
            assert_eq!(capability_tier(role), Some("leaf"), "role={role}");
            assert!(is_light_role(Some(role)), "is_light_role({role})");
        }
        // Solo deep research stays on frontier deep tier.
        assert_eq!(capability_tier("research"), Some("deep"));
    }

    fn test_claude_launcher() -> Launcher {
        Launcher {
            id: "claude:builtin-claude".into(),
            label: "Claude".into(),
            agent: crate::launch::AgentSpec::new("claude"),
            permission_mode: crate::launch::PermissionMode::Auto,
            status: Some(AgentStatus::Ready { account: None }),
            program: Some(std::path::PathBuf::from("/usr/bin/true")),
        }
    }

    fn set_project_role_route(core: &Core, project: &str, route: RoleRoute) {
        use crate::server::board_state::BoardParts;
        use sikemux_process::sync::Locked;
        let mut state = core.boards().state.locked();
        let board = state.made(project);
        board.settings.role_routes.push(route);
        core.boards().save(&mut state, project);
    }

    #[test]
    fn leaf_chain_prefers_local_omlx_then_flash_haiku_then_cheap_api() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(Default::default(), Some(dir.path())).expect("core");
        let launchers = vec![test_claude_launcher()];
        let on_hand = vec![
            OnHand {
                id: "ollama".to_owned(),
                kind: Kind::Local,
                agents: vec!["claude".to_owned()],
                models: vec!["qwen3:14b".to_owned()],
            },
            OnHand {
                id: "omlx".to_owned(),
                kind: Kind::Local,
                agents: vec!["claude".to_owned()],
                models: vec!["qwen3-coder-30b".to_owned()],
            },
            OnHand {
                id: "deepseek".to_owned(),
                kind: Kind::Api,
                agents: vec!["claude".to_owned()],
                models: vec!["deepseek-chat".to_owned()],
            },
        ];

        let chain = leaf_chain_from(&core, dir.path(), &launchers, &on_hand);
        let omlx_pos = chain
            .iter()
            .position(|c| c.provider.as_deref() == Some("omlx"))
            .expect("omlx candidate must be present");
        let ollama_pos = chain
            .iter()
            .position(|c| c.provider.as_deref() == Some("ollama"))
            .expect("other local runner candidate must be present");
        let haiku_pos = chain
            .iter()
            .position(|c| c.cli == "claude" && c.model.as_deref() == Some("haiku"))
            .expect("claude haiku candidate must be present");
        let api_pos = chain
            .iter()
            .position(|c| c.provider.as_deref() == Some("deepseek"))
            .expect("cheap API candidate must be present");
        assert!(
            omlx_pos < ollama_pos && ollama_pos < haiku_pos && haiku_pos < api_pos,
            "leaf chain must order local oMLX -> other local -> Flash/Haiku -> cheap API: {chain:?}"
        );
    }

    #[test]
    fn leaf_local_placement_never_picks_uninstalled_cli_or_org_refused_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(Default::default(), Some(dir.path())).expect("core");
        let claude_launcher = test_claude_launcher();
        let org_refused_id = format!("{}other-org-deepseek", crate::launch::providers::ORG_ROUTE);
        let on_hand = vec![
            OnHand {
                id: "omlx".to_owned(),
                kind: Kind::Local,
                agents: vec!["claude".to_owned()],
                models: vec!["qwen3-coder-30b".to_owned()],
            },
            OnHand {
                id: org_refused_id.clone(),
                kind: Kind::Api,
                agents: vec!["claude".to_owned()],
                models: vec!["deepseek-chat".to_owned()],
            },
        ];

        // 1. With no installed CLIs (`launchers = &[]`), provider_candidate must NOT select
        //    the uninstalled CLI for oMLX or any other provider.
        let chain_no_launchers = leaf_chain_from(&core, dir.path(), &[], &on_hand);
        assert!(
            chain_no_launchers
                .iter()
                .all(|c| c.provider.as_deref() != Some("omlx")),
            "uninstalled CLI must never be picked for oMLX: {chain_no_launchers:?}"
        );

        // 2. Even with claude installed, an org-refused provider is filtered out of leaf_chain_from
        //    and out of candidates_for_placement (even if added via custom role_routes override).
        let chain_with_launcher = leaf_chain_from(
            &core,
            dir.path(),
            std::slice::from_ref(&claude_launcher),
            &on_hand,
        );
        assert!(
            chain_with_launcher
                .iter()
                .all(|c| c.provider.as_deref() != Some(org_refused_id.as_str())),
            "org-refused provider must be filtered out of leaf chain: {chain_with_launcher:?}"
        );

        core.workspaces().set_launchers(vec![claude_launcher]);
        let project = dir.path().to_string_lossy().into_owned();
        set_project_role_route(
            &core,
            &project,
            RoleRoute {
                role: "leaf".to_owned(),
                chain: vec![
                    RoleCandidate {
                        cli: "claude".to_owned(),
                        model: Some("deepseek-chat".to_owned()),
                        effort: None,
                        provider: Some(org_refused_id.clone()),
                    },
                    RoleCandidate {
                        cli: "codex".to_owned(),
                        model: Some("qwen3-coder-30b".to_owned()),
                        effort: None,
                        provider: Some("omlx".to_owned()),
                    },
                    candidate("claude", Some("haiku"), Some("low")),
                ],
                custom: true,
            },
        );

        let plan = candidates_for_placement(
            &core,
            RoleRequest {
                project: &project,
                cwd: dir.path(),
                role: "leaf",
                lead_cli: Some("claude"),
                explicit_cli: None,
                explicit_model: None,
                explicit_effort: None,
                explicit_provider: None,
            },
        )
        .expect("placement plan");
        assert!(
            plan.candidates
                .iter()
                .all(|c| c.provider.as_deref() != Some(org_refused_id.as_str())),
            "org-refused provider must be filtered from placement plan: {:?}",
            plan.candidates
        );
        assert!(
            plan.candidates
                .iter()
                .all(|c| !(c.cli == "codex" && c.provider.as_deref() == Some("omlx"))),
            "uninstalled CLI custom provider must be filtered from placement plan: {:?}",
            plan.candidates
        );
        assert_eq!(plan.candidates[0].cli, "claude");
        assert_eq!(plan.candidates[0].model.as_deref(), Some("haiku"));
    }

    #[test]
    fn resolve_for_remote_status_never_leaks_local_omlx_when_peer_missing_status_or_zero_room() {
        use crate::server::hosts::machine::{CliRoom, HostPressure, HostStatus, PROTOCOL_GEN};

        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(Default::default(), Some(dir.path())).expect("core");
        let project = dir.path().to_string_lossy().into_owned();

        // Install a local launcher + local custom oMLX route as candidates[0] followed by a
        // remote-eligible claude/haiku candidate.
        core.workspaces()
            .set_launchers(vec![test_claude_launcher()]);
        set_project_role_route(
            &core,
            &project,
            RoleRoute {
                role: "leaf".to_owned(),
                chain: vec![
                    RoleCandidate {
                        cli: "claude".to_owned(),
                        model: Some("local-omlx-qwen3-30b".to_owned()),
                        effort: None,
                        provider: Some("omlx".to_owned()),
                    },
                    candidate("claude", Some("haiku"), Some("low")),
                ],
                custom: true,
            },
        );

        let req = RoleRequest {
            project: &project,
            cwd: dir.path(),
            role: "leaf",
            lead_cli: Some("claude"),
            explicit_cli: None,
            explicit_model: None,
            explicit_effort: None,
            explicit_provider: None,
        };

        // 1. Peer status is None: must pick first `provider.is_none()` candidate, never local oMLX.
        let no_status =
            resolve_for_remote_status(&core, req, "linux-peer", None).expect("fallback");
        assert!(
            no_status.provider.is_none(),
            "remote fallback must never carry a local provider: {no_status:?}"
        );
        assert_ne!(
            no_status.model.as_deref(),
            Some("local-omlx-qwen3-30b"),
            "remote fallback must never leak local oMLX model"
        );
        assert_eq!(no_status.model.as_deref(), Some("haiku"));

        // 2. Peer status has 0% room on all CLIs: must return explicit Err, never local oMLX.
        let zero_room = HostStatus {
            protocol_gen: PROTOCOL_GEN,
            os: "linux".into(),
            arch: "x86_64".into(),
            kind: None,
            cores: 8,
            memory_total: 32 << 30,
            memory_used: 8 << 30,
            pressure: HostPressure::default(),
            heaviest_agent: None,
            disk_free: 100 << 30,
            active_agents: 0,
            builds_in_use: 0,
            capabilities: Vec::new(),
            tools: Vec::new(),
            clis: vec![CliRoom {
                cli: "claude".into(),
                room_pct: 0,
                auth_expired: false,
                auth_verified_at: None,
            }],
            browser_home: false,
            browser_headless: false,
            tailnet_id: None,
            addresses: Vec::new(),
            shed: None,
        };
        let err = resolve_for_remote_status(&core, req, "linux-peer", Some(&zero_room))
            .expect_err("0% room on remote peer must return explicit error");
        assert!(
            err.contains("0% room") || err.contains("no available CLI"),
            "unexpected error: {err}"
        );
    }
}
