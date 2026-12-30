//! `agent_spawn` with `resume` for a worker that closed on a linked host: the host it ran on
//! takes up its session again, in its checkout there, as the same lead's worker.

use crate::server::parts::Parts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;

use crate::cli::protocol::{is_tool_agent_id, HarnessRequest};
use sikemux_wire::protocol::AgentStatus;

use super::super::connection::blocking;
use super::super::names::Adopted;
use super::super::saved;
use super::super::spawn::{self as local, ForHost};
use super::super::workspace::LauncherId;
use super::super::worktree;
use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::route::pin;
use super::spawn::{self as remote, LeadParams, MAX_PROMPT_BYTES, SPAWN_WAIT};
use super::team::{Foreign, RemoteOrgPolicy, Tree, WorkerSpec};
use super::{call, find, name_of, Failed};

/// The closed worker of `lead` called `wanted`, by name or agent id, that ran on a linked host.
pub(crate) fn closed_elsewhere(core: &Core, lead: &str, wanted: &str) -> Option<Foreign> {
    let wanted = wanted.trim().trim_start_matches('@');
    core.hosts().team.closed_worker(lead, wanted, None)
}

/// Reopens the worker `wanted` that closed on `host`, or on whichever host it ran on, and hands
/// it `prompt` once it is ready.
pub(crate) async fn reopen(
    core: &Arc<Core>,
    request: &HarnessRequest,
    host: Option<&str>,
    wanted: &str,
    prompt: String,
) -> Result<Value, String> {
    let lead_id = request
        .agent_id
        .clone()
        .ok_or("agent_spawn needs the calling agent's id")?;
    let wanted = wanted.trim().trim_start_matches('@');
    let link = host.map(|host| find(core, host)).transpose()?;
    let closed = core
        .hosts()
        .team
        .closed_worker(&lead_id, wanted, link.as_ref().map(|link| link.id.as_str()))
        .ok_or_else(|| match &link {
            Some(link) => format!("none of your workers that closed on {} is called {wanted}; resume with host takes the worker's name or agent id", link.name),
            None => format!("none of your workers that closed on a linked host is called {wanted}"),
        })?;
    let link = match link {
        Some(link) => link,
        None => find(core, &closed.host)?,
    };
    let reports = !matches!(request.params.get("report"), Some(Value::Bool(false)));
    let (lead, lead_cwd) = {
        let (core, lead_id, project) = (core.clone(), lead_id.clone(), request.project.clone());
        blocking(move || local::lead_of(&core, &lead_id, &project).map_err(Into::into))
            .await
            .map_err(|error| error.to_string())?
    };
    let wanted_mode = closed
        .permission_mode
        .unwrap_or_else(|| core.workspaces().worker_permission_mode(&lead, &closed.cli));
    let prev_spec = core.hosts().team.worker_spec(&closed.agent_id);
    let requested_model = request
        .params
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let requested_effort = request
        .params
        .get("effort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let requested_read_only = request.params.get("readOnly").and_then(Value::as_bool);
    let model = requested_model.or_else(|| prev_spec.as_ref().and_then(|s| s.model.clone()));
    let effort = requested_effort.or_else(|| prev_spec.as_ref().and_then(|s| s.effort.clone()));
    let read_only = requested_read_only.or_else(|| prev_spec.as_ref().map(|s| s.read_only));
    let target_project = (!closed.project.is_empty())
        .then_some(closed.project.as_str())
        .or((!request.project.is_empty()).then_some(request.project.as_str()));
    crate::server::yolo_policy::refresh_if_expired_for_project_or_cwd(
        core,
        target_project,
        &lead_cwd,
    )
    .await;
    let (org_id, org_policy) =
        crate::server::yolo_policy::resolve_org_and_policy_for_project_or_cwd(
            core,
            target_project,
            &lead_cwd,
        );
    let (clamped_mode, _) = crate::server::yolo_policy::enforce_launch_for_project(
        core,
        target_project,
        &lead_cwd,
        wanted_mode,
        &closed.cli,
    );
    core.hosts().team.set_worker_spec(
        &closed.agent_id,
        WorkerSpec {
            model: model.clone(),
            effort: effort.clone(),
            read_only: read_only.unwrap_or(false),
        },
    );
    let named = core.names().adopt(
        Adopted {
            agent_id: &closed.agent_id,
            name: &closed.name,
            project: closed.project.clone(),
            parent: Some(&lead_id),
            provider: &closed.cli,
            reports,
            task: None,
        },
        core.open_agents(),
    );
    let id = super::call_id();
    let now = epoch_ms();
    core.hosts().team.add(Foreign {
        name: named.name.clone(),
        status: AgentStatus::Starting,
        said: None,
        active_at: Some(now),
        last_heard: Some(now),
        landed: None,
        pending: Some(id.clone()),
        permission_mode: Some(clamped_mode),
        ..closed.clone()
    });
    pin(core);
    let (spawn_pack, research_delta) = {
        let (core, project, agent_id, prompt_str) = (
            core.clone(),
            request.project.clone(),
            closed.agent_id.clone(),
            prompt.clone(),
        );
        blocking(move || {
            let pack =
                local::compute_spawn_context_sync(&core, &project, &agent_id, "", &prompt_str);
            let delta = remote::collect_research_delta_catchup(&core, &project);
            Ok((pack, delta))
        })
        .await
        .unwrap_or_default()
    };
    let lead_lineage = remote::collect_lead_lineage(core, &lead_id);
    let params = params_of::<asks::Reopen>(&ReopenParams {
        agent_id: closed.agent_id.clone(),
        name: named.name.clone(),
        lead: LeadParams {
            agent_id: lead_id.clone(),
            name: core.names().name_or_id(&lead_id),
            cli: lead.provider.clone(),
            mode: Some(clamped_mode.as_str().to_owned()),
        },
        reports,
        prompt,
        dynamic_tail: None,
        research_delta,
        lead_lineage,
        model,
        effort,
        read_only,
        org_id,
        org_policy,
    });
    let handle = |name: &str| crate::server::names::at_name(name);
    match call(
        core,
        &link.id,
        asks::Reopen::METHOD,
        params,
        None,
        SPAWN_WAIT,
        &id,
    )
    .await
    {
        Ok(answer) => {
            let name = remote::started_as(core, &closed.agent_id, &named.name, &answer);
            let mut out = json!({
                "name": handle(&name),
                "agentId": closed.agent_id,
                "host": link.name,
                "cli": closed.cli,
                "resumed": answer.get("resumed"),
                "reportsBack": reports,
                "note": format!(
                    "{} is reopening its session on {} in its checkout there, and gets your prompt once it is ready. Each time its turn ends, its new commits come back to a branch in your checkout{}.",
                    handle(&name),
                    link.name,
                    if reports { " and its final answer comes to you as a message, unless it ends on something set to wake it and asks nothing" } else { "" },
                ),
            });
            let _ = local::attach_related_context(&mut out, spawn_pack);
            Ok(out)
        }
        Err(Failed::Unknown(_) | Failed::Retry(_)) => {
            remote::settle_later(core, &link.id, &closed.agent_id);
            Ok(json!({
                "name": handle(&named.name),
                "agentId": closed.agent_id,
                "host": link.name,
                "started": "not known yet",
                "note": format!("{} did not answer in time, so whether {} reopened on {} is not known yet. Do not reopen it again: Sikemux asks {} until it knows, and tells you.", link.name, handle(&named.name), link.name, link.name),
            }))
        }
        Err(error) => {
            remote::not_started(core, &closed.agent_id);
            Err(format!(
                "{} did not reopen on {}: {error}",
                crate::server::names::at_name(&closed.name),
                link.name
            ))
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReopenParams {
    agent_id: String,
    name: String,
    lead: LeadParams,
    reports: bool,
    prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dynamic_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    research_delta: Option<remote::ResearchDeltaCatchup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lead_lineage: Vec<crate::server::names::LineageEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    org_policy: Option<sikemux_drivers::policy::OrgAutonomyPolicy>,
}

/// A linked host asks this one to take up again the session of a worker of its agent that
/// closed here.
pub(super) async fn reopen_here(
    core: &Arc<Core>,
    host: &str,
    params: ReopenParams,
) -> Result<Value, String> {
    if !is_tool_agent_id(&params.agent_id) || !is_tool_agent_id(&params.lead.agent_id) {
        return Err("that is not an agent id".into());
    }
    if params.prompt.trim().is_empty() || params.prompt.len() > MAX_PROMPT_BYTES {
        return Err("the prompt is empty or too long".into());
    }
    if core.open_agents().contains(&params.agent_id) {
        return Err("that agent still runs here".into());
    }
    core.names().settle(core.open_agents());
    let (_, ran) = core
        .names()
        .closed_worker(&params.lead.agent_id, &params.agent_id)
        .ok_or("this host no longer keeps the session of that worker")?;
    let (saved, resumed) = {
        let (core, ran) = (core.clone(), ran.clone());
        blocking(move || {
            let saved = saved::locate(&core, &ran.session_id, Some(&ran.provider))?;
            if saved.open.is_some() {
                return Err("another agent here has its session open".into());
            }
            let resumed = worktree::agent::resumed_in(&saved.project, None)?;
            Ok((saved, resumed))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let project = core.workspaces().project_of(&resumed.cwd);
    if let Some(delta) = params.research_delta.clone() {
        let (core_for_delta, project_for_delta) = (core.clone(), project.clone());
        let _ = blocking(move || {
            let _ =
                remote::apply_research_delta_catchup(&core_for_delta, &project_for_delta, &delta);
            Ok(())
        })
        .await;
    }
    remote::take_lead(core, host, &params.lead, &project);
    remote::apply_lead_lineage(core, &params.lead.agent_id, params.lead_lineage.clone());
    let existing_tree = core.hosts().team.tree(&params.agent_id);
    let read_only = params
        .read_only
        .or_else(|| existing_tree.as_ref().map(|tree| tree.read_only))
        .unwrap_or(false);
    if existing_tree.is_none() {
        if let Some(wt) = resumed.worktree {
            core.hosts().team.add_tree(Tree {
                agent_id: params.agent_id.clone(),
                repo: wt.repo,
                path: wt.path,
                branch: wt.branch,
                base: wt.start_sha,
                lead_changes: None,
                sent: None,
                workspace_sync: false,
                zero_commit_git: false,
                base_manifest: None,
                remote_only: false,
                repo_alias: None,
                read_only,
            });
        }
    }
    if params.org_id.is_some() || params.org_policy.is_some() {
        core.hosts().team.set_remote_org_policy(
            &params.agent_id,
            RemoteOrgPolicy {
                org_id: params.org_id.clone(),
                policy: params.org_policy.clone(),
                cwd: resumed.cwd.clone(),
            },
        );
    }
    let _ = core
        .hosts()
        .outbox
        .take(host, |post| post.key.as_deref() == Some("team"));
    let lead = &params.lead;
    let session = saved.session_id.clone();
    let was = core.workspaces().closed_agent(&params.agent_id);
    let profile = was
        .as_ref()
        .and_then(|was| was.profile_id.clone())
        .or_else(|| ran.profile.clone());
    let model = params
        .model
        .clone()
        .or_else(|| was.as_ref().and_then(|was| was.model.clone()));
    let effort = params
        .effort
        .as_deref()
        .and_then(|effort| crate::agent_accounts::defaults::clean_effort(&ran.provider, effort))
        .or_else(|| was.as_ref().and_then(|was| was.effort.clone()));
    let mode = lead.mode.clone().or_else(|| {
        was.as_ref()
            .map(|was| was.permission_mode.as_str().to_owned())
    });
    let plan = ForHost {
        agent_id: params.agent_id.clone(),
        name: params.name.clone(),
        lead_id: lead.agent_id.clone(),
        lead_name: format!("{} on {}", lead.name, name_of(core, host)),
        lead_cli: if lead.cli.is_empty() {
            "agent".to_owned()
        } else {
            lead.cli.clone()
        },
        mode,
        provider: ran.provider.clone(),
        model,
        effort,
        title: ran.title.clone(),
        reports: params.reports,
        cwd: resumed.cwd,
        prompt: params.prompt,
        launcher: profile
            .as_deref()
            .map(|profile| LauncherId::on(&ran.provider, profile).to_string()),
        resume: Some(saved),
        dynamic_tail: params.dynamic_tail,
    };
    if let Some(org_id) = params.org_id.as_deref() {
        crate::server::yolo_policy::refresh_if_expired_for_org(core, org_id).await;
    }
    crate::server::yolo_policy::refresh_if_expired_for_cwd(core, &plan.cwd).await;
    let agent_id_for_ro = params.agent_id.clone();
    let core_for_cleanup = core.clone();
    let core = core.clone();
    let mut answer = match blocking(move || {
        let answer = local::start_for_host(&core, plan)?;
        if read_only {
            super::super::swarm_safety::mark_read_only(&core, &agent_id_for_ro);
        }
        super::changed(&core);
        Ok(answer)
    })
    .await
    {
        Ok(answer) => answer,
        Err(error) => {
            core_for_cleanup
                .hosts()
                .team
                .remove_remote_org_policy(&params.agent_id);
            return Err(error.to_string());
        }
    };
    if let Some(fields) = answer.as_object_mut() {
        fields.insert("resumed".into(), session.into());
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_drivers::policy::{OrgAutonomyPolicy, YoloMode};

    #[test]
    fn reopen_params_preserve_yolo_read_only_model_effort_and_org_policy() {
        let policy = OrgAutonomyPolicy {
            yolo_mode: YoloMode::Disabled,
            org_name: Some("Acme".into()),
            ..Default::default()
        };

        let params = ReopenParams {
            agent_id: "agent-worker-1".into(),
            name: "worker-1".into(),
            lead: LeadParams {
                agent_id: "agent-lead".into(),
                name: "chief".into(),
                cli: "claude".into(),
                mode: Some("bypass".into()),
            },
            reports: true,
            prompt: "continue".into(),
            dynamic_tail: None,
            research_delta: None,
            lead_lineage: Vec::new(),
            model: Some("claude-opus-4-6".into()),
            effort: Some("high".into()),
            read_only: Some(true),
            org_id: Some("org-acme".into()),
            org_policy: Some(policy),
        };

        let wire = serde_json::to_value(&params).expect("serialize ReopenParams");
        let roundtrip: ReopenParams =
            serde_json::from_value(wire).expect("deserialize ReopenParams");
        assert_eq!(roundtrip.lead.mode.as_deref(), Some("bypass"));
        assert_eq!(roundtrip.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(roundtrip.effort.as_deref(), Some("high"));
        assert_eq!(roundtrip.read_only, Some(true));
        assert_eq!(roundtrip.org_id.as_deref(), Some("org-acme"));
        assert_eq!(
            roundtrip.org_policy.as_ref().map(|p| p.yolo_mode),
            Some(YoloMode::Disabled)
        );
    }
}
