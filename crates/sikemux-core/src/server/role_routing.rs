//! Core-driven semantic role routing and cross-lab quota failover for `agent_spawn`.

use std::path::Path;

use serde_json::{json, Value};
use sikemux_view::playbook::{RoleCandidate, RoleRoute};

use crate::agent_accounts::status::AgentStatus;
use crate::agent_accounts::usage;
use crate::server::agent_accounts::Placing;
use crate::server::workspace::Launcher;
use crate::server::workspace_state::WorkspaceParts;

use super::Core;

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

pub(crate) struct ResolvedRole {
    pub role: String,
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub provider: Option<String>,
    pub routed_because: String,
    pub failover_from: Option<String>,
}

pub(crate) fn canonical_role(raw: &str) -> String {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "code" | "eng" | "build" | "backend" | "frontend" => "engineering".to_owned(),
        "ui" | "ux" | "visual" | "mockup" => "design".to_owned(),
        "write" | "docs" | "copy" | "writeup" | "write-up" => "writing".to_owned(),
        "scout" | "audit" | "explore" => "research".to_owned(),
        "reviewer" | "qa" | "verify" => "review".to_owned(),
        "fast" | "light" | "quick" => "triage".to_owned(),
        _ => normalized,
    }
}

fn candidate(cli: &str, model: Option<&str>, effort: Option<&str>) -> RoleCandidate {
    RoleCandidate {
        cli: cli.to_owned(),
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        provider: None,
    }
}

fn default_routes(lead_cli: Option<&str>) -> Vec<RoleRoute> {
    let neon = || candidate("antigravity", Some("gemini-4-neon"), Some("high"));
    let neon_med = || candidate("antigravity", Some("gemini-4-neon"), Some("medium"));
    let opus = || candidate("claude", Some("default"), Some("medium"));
    let fable = || candidate("claude", Some("fable"), Some("xhigh"));
    let sonnet = || candidate("claude", Some("sonnet"), Some("low"));
    let codex = || candidate("codex", None, None);

    let review_chain = match lead_cli {
        Some("antigravity") => vec![opus(), codex(), neon()],
        Some("claude") => vec![neon(), codex(), opus()],
        Some("codex") => vec![opus(), neon(), codex()],
        _ => vec![opus(), neon(), codex()],
    };

    vec![
        RoleRoute {
            role: "engineering".to_owned(),
            chain: vec![neon(), opus(), codex()],
            custom: false,
        },
        RoleRoute {
            role: "research".to_owned(),
            chain: vec![neon(), opus(), codex()],
            custom: false,
        },
        RoleRoute {
            role: "writing".to_owned(),
            chain: vec![neon(), opus(), codex()],
            custom: false,
        },
        RoleRoute {
            role: "design".to_owned(),
            chain: vec![fable(), opus()],
            custom: false,
        },
        RoleRoute {
            role: "review".to_owned(),
            chain: review_chain,
            custom: false,
        },
        RoleRoute {
            role: "triage".to_owned(),
            chain: vec![neon_med(), sonnet(), codex()],
            custom: false,
        },
    ]
}

pub(crate) fn routes_for(core: &Core, project: &str, lead_cli: Option<&str>) -> Vec<RoleRoute> {
    let mut routes = default_routes(lead_cli);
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

fn launcher_signed_in(launcher: &Launcher) -> bool {
    match &launcher.status {
        Some(AgentStatus::Ready { .. }) => true,
        None | Some(AgentStatus::Unknown) => usage::last_reading(
            &launcher.agent.provider,
            launcher.agent.config_path.as_deref(),
        )
        .is_some(),
        Some(AgentStatus::Missing | AgentStatus::Broken { .. } | AgentStatus::SignedOut) => false,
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
    let role = canonical_role(req.role);
    let routes = routes_for(core, req.project, req.lead_cli);
    let route = routes
        .iter()
        .find(|route| route.role == role)
        .ok_or_else(|| {
            let known: Vec<&str> = routes.iter().map(|route| route.role.as_str()).collect();
            format!(
                "unknown role \"{}\". Available roles: {}",
                req.role,
                known.join(", ")
            )
        })?;

    if let Some(cli) = req.explicit_cli {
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
            role: route.role.clone(),
            cli: cli.to_owned(),
            model,
            effort,
            provider,
            routed_because: format!("role {} with explicit cli {cli}", route.role),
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
            (format!("role {} -> {chosen_label}", route.role), None)
        } else if let Some((primary, reason)) = skipped.first() {
            (
                format!(
                    "role {} failed over from {primary} ({reason}) -> {chosen_label}",
                    route.role
                ),
                Some(primary.clone()),
            )
        } else {
            (format!("role {} -> {chosen_label}", route.role), None)
        };
        return Ok(ResolvedRole {
            role: route.role.clone(),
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
        "role \"{}\" has no available candidate here: {detail}",
        route.role
    ))
}

/// Resolves a role for remote placement where the target host runs on its own sign-ins.
pub(crate) fn primary_for_remote(
    core: &Core,
    req: RoleRequest<'_>,
) -> Result<ResolvedRole, String> {
    let role = canonical_role(req.role);
    let routes = routes_for(core, req.project, req.lead_cli);
    let route = routes
        .iter()
        .find(|route| route.role == role)
        .ok_or_else(|| {
            let known: Vec<&str> = routes.iter().map(|route| route.role.as_str()).collect();
            format!(
                "unknown role \"{}\". Available roles: {}",
                req.role,
                known.join(", ")
            )
        })?;
    let picked = if let Some(cli) = req.explicit_cli {
        route
            .chain
            .iter()
            .find(|candidate| candidate.cli.eq_ignore_ascii_case(cli))
            .cloned()
            .unwrap_or_else(|| RoleCandidate {
                cli: cli.to_owned(),
                ..RoleCandidate::default()
            })
    } else {
        route
            .chain
            .first()
            .cloned()
            .ok_or_else(|| format!("role \"{}\" has no candidates configured", route.role))?
    };
    let cli = req.explicit_cli.map(str::to_owned).unwrap_or(picked.cli);
    let model = req.explicit_model.map(str::to_owned).or(picked.model);
    let effort = req.explicit_effort.map(str::to_owned).or(picked.effort);
    let chosen_label = format_candidate(&RoleCandidate {
        cli: cli.clone(),
        model: model.clone(),
        effort: effort.clone(),
        provider: None,
    });
    Ok(ResolvedRole {
        role: route.role.clone(),
        cli,
        model,
        effort,
        provider: None,
        routed_because: format!("role {} -> {chosen_label}", route.role),
        failover_from: None,
    })
}

pub(crate) fn chain_clis_for(
    core: &Core,
    project: &str,
    raw_role: &str,
    lead_cli: Option<&str>,
) -> Vec<String> {
    let role = canonical_role(raw_role);
    let routes = routes_for(core, project, lead_cli);
    let Some(route) = routes.into_iter().find(|route| route.role == role) else {
        return Vec::new();
    };
    let mut clis = Vec::new();
    for candidate in route.chain {
        if !clis.contains(&candidate.cli) {
            clis.push(candidate.cli);
        }
    }
    clis
}

pub(crate) fn summary_text(core: &Core, project: &str) -> String {
    let routes = routes_for(core, project, None);
    let mut lines = Vec::with_capacity(routes.len() + 1);
    lines.push("Pass role to agent_spawn (explicit cli/model/effort always override):".to_owned());
    for route in routes {
        let chain = route
            .chain
            .iter()
            .map(format_candidate)
            .collect::<Vec<_>>()
            .join(" -> ");
        lines.push(format!("- {}: {chain}", route.role));
    }
    lines.join("\n")
}

pub(crate) fn summary_json(core: &Core, project: &str) -> Vec<Value> {
    routes_for(core, project, None)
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
