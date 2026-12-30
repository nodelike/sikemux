use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_view::workspace::WorkspaceAgent;

use super::super::caller::text_param;
use super::super::connection::blocking;
use super::super::messages;
use super::super::names::Worker;
use super::super::workspace::{new_agent, LauncherId};
use super::super::Core;
use super::launch::{
    check_spawn_depth, default_worker_effort, effort_param, is_read_only_worker, reports_back,
    task_title,
};
use super::{hire_held, lead_of, rename_in, woken_by_answers, MAX_MODEL_CHARS, REPORTS};
use crate::cli::protocol::HarnessRequest;
use crate::launch::PermissionMode;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;

const TERMINAL_READY_WAIT: Duration = Duration::from_secs(120);

struct Opening {
    agent_id: String,
    name: String,
    provider: String,
    model: Option<String>,
    effort: Option<String>,
    permission_mode: PermissionMode,
    launcher: Option<String>,
    lead_id: String,
    lead_name: String,
    lead_cli: String,
    reports: bool,
    group: Option<messages::group::GroupSpec>,
}

fn plan_terminal(core: &Core, request: &HarnessRequest) -> Result<Opening, String> {
    let lead_id = request
        .agent_id
        .clone()
        .ok_or("agent_spawn needs the calling agent's id")?;
    let params = &request.params;
    let explicit_cli = text_param(params, "cli", 64)?.map(|cli| cli.trim().to_lowercase());
    let explicit_model =
        text_param(params, "model", MAX_MODEL_CHARS)?.map(|model| model.trim().to_owned());
    let explicit_effort = text_param(params, "effort", 32)?.map(|effort| effort.trim().to_owned());
    let role_param = text_param(params, "role", 64)?.map(str::to_owned);
    if text_param(params, "provider", 64)?.is_some() {
        return Err("provider works only for a chat; leave mode out to start one".into());
    }
    let reports = reports_back(params)?;
    let group = messages::group::parse_group_spec(params)?;
    let task = task_title(params)?;
    check_spawn_depth(core, &lead_id, is_read_only_worker(params, false))?;
    if super::super::hosts::route::lead_host(core, &lead_id).is_some() {
        return Err("your team's lead runs on another host, so the agents you start run as chats; leave out mode".into());
    }
    let _one_at_a_time = core.harness().spawning.one_at_a_time();
    let (lead, cwd) = lead_of(core, &lead_id, &request.project)?;
    let project = super::super::caller::project_of(core, request);
    let resolved_role = role_param
        .as_deref()
        .map(|role| {
            super::super::role_routing::resolve(
                core,
                super::super::role_routing::RoleRequest {
                    project: &project,
                    cwd: &cwd,
                    role,
                    lead_cli: lead.cli(),
                    explicit_cli: explicit_cli.as_deref(),
                    explicit_model: explicit_model.as_deref(),
                    explicit_effort: explicit_effort.as_deref(),
                    explicit_provider: None,
                },
            )
        })
        .transpose()?;
    let provider = explicit_cli
        .or_else(|| resolved_role.as_ref().map(|role| role.cli.clone()))
        .ok_or("cli or role must name the agent to start, such as claude or engineering")?;
    if let Some(reason) = crate::server::yolo_policy::refuses_agent(core, &cwd, &provider) {
        return Err(reason);
    }
    if crate::agent_catalog::agent(&provider).is_none() {
        return Err(format!(
            "{provider} is not an agent Sikemux runs in a terminal"
        ));
    }
    let model =
        explicit_model.or_else(|| resolved_role.as_ref().and_then(|role| role.model.clone()));
    let same = lead.provider == provider;
    let wanted_mode = core.workspaces().worker_permission_mode(&lead, &provider);
    let (permission_mode, _) = crate::server::yolo_policy::enforce_launch_for_project(
        core,
        Some(&project),
        &cwd,
        wanted_mode,
        &provider,
    );
    let model = model.or_else(|| {
        lead.launch
            .as_ref()
            .filter(|_| same)
            .and_then(|launch| launch.model.clone())
    });
    let effort = effort_param(params, &provider)?
        .or_else(|| {
            resolved_role
                .as_ref()
                .and_then(|role| role.effort.as_deref())
                .and_then(|effort| crate::agent_accounts::defaults::clean_effort(&provider, effort))
        })
        .or_else(|| default_worker_effort(&provider, model.as_deref()));
    let agent_id = crate::server::names::new_agent_id();
    let named = hire_held(
        core,
        Worker {
            agent_id: &agent_id,
            lead: &lead_id,
            project: None,
            provider: &provider,
            session: None,
            reports,
            task: Some(&task),
        },
    )?;
    core.harness().spawning.opening().insert(agent_id.clone());
    rename_in(core, &lead_id);
    let lead_name = core
        .names()
        .name(&lead_id)
        .unwrap_or_else(|| lead_id.clone());
    Ok(Opening {
        agent_id,
        name: named.name,
        model,
        effort,
        permission_mode,
        lead_cli: lead.cli_word().to_owned(),
        launcher: lead.launcher.filter(|_| same),
        provider,
        lead_id,
        lead_name,
        reports,
        group,
    })
}

async fn open_terminal(core: &Arc<Core>, opening: &Opening) -> Result<(), String> {
    let lead = core
        .workspaces()
        .agent(&opening.lead_id)
        .ok_or("the agent that asked for it is no longer open in Sikemux")?;
    let same = lead.provider == opening.provider;
    let on_launcher = opening
        .launcher
        .as_deref()
        .map(LauncherId::parse)
        .filter(|launcher| launcher.kind == opening.provider)
        .and_then(|launcher| launcher.account)
        .map(str::to_owned);
    core.workspaces()
        .put_agent(WorkspaceAgent {
            lead: Some(lead.id),
            profile_id: on_launcher.or(lead.profile_id.filter(|_| same)),
            model: opening.model.clone(),
            effort: opening
                .effort
                .clone()
                .or(lead.effort.filter(|_| same && opening.model == lead.model)),
            worktree: lead.worktree,
            group: opening.group.as_ref().map(|spec| spec.id.clone()),
            ..new_agent(
                opening.agent_id.clone(),
                opening.provider.clone(),
                lead.project,
                lead.cwd,
                opening.permission_mode,
            )
        })
        .map_err(|error| error.to_string())?;
    super::super::launching::start_terminal(
        core,
        &opening.agent_id,
        super::super::spare::opening_size(core),
        None,
    )
    .await
    .map(drop)
    .map_err(|error| error.to_string())
}

pub(super) async fn spawn_terminal(
    core: &Arc<Core>,
    request: &HarnessRequest,
    prompt: String,
    mut batch_slot: Option<messages::group::PendingBatchSlot>,
) -> Result<Value, String> {
    let opening = {
        let (core, request) = (core.clone(), request.clone());
        blocking(move || plan_terminal(&core, &request).map_err(Into::into))
            .await
            .map_err(|error| error.to_string())?
    };
    let opened = open_terminal(core, &opening).await;
    core.harness().spawning.opening().remove(&opening.agent_id);
    if let Err(error) = opened {
        core.names().forget(&opening.agent_id);
        return Err(format!(
            "{} did not start: {error}",
            super::super::names::at_name(&opening.name)
        ));
    }
    if opening.reports {
        if let Some(spec) = &opening.group {
            messages::group::register_member_with_slot(
                core,
                &opening.lead_id,
                &opening.agent_id,
                &opening.name,
                spec,
                batch_slot.take(),
            );
        }
    }
    let task = messages::task(
        core,
        &opening.agent_id,
        &opening.lead_id,
        &opening.lead_name,
        &opening.lead_cli,
        opening.reports,
        prompt,
    );
    core.harness().mailbox.task_waits(&opening.agent_id, task);
    let watcher = core.clone();
    let (agent_id, name, lead_id) = (
        opening.agent_id.clone(),
        opening.name.clone(),
        opening.lead_id.clone(),
    );
    sikemux_base::runtime::spawn_task(async move {
        tokio::time::sleep(TERMINAL_READY_WAIT).await;
        if messages::is_waiting(&watcher, &agent_id, messages::TASK)
            && watcher.agent_session(&agent_id).is_some()
        {
            messages::report_as(
                &watcher,
                agent_id,
                Some(name.clone()),
                lead_id,
                format!("{} has not shown its prompt in its terminal yet, so it has not got your prompt. It may be waiting on the person, such as to trust the folder; it gets your prompt once it is ready.", super::super::names::at_name(&name)),
            )
            .await;
        }
    });
    let reports = opening.reports;
    let shown = super::super::names::at_name(&opening.name);
    let mut answer = json!({
        "name": shown,
        "agentId": opening.agent_id,
        "cli": opening.provider,
        "model": opening.model,
        "mode": "terminal",
        "reportsBack": opening.reports,
        "note": format!(
            "{shown} is starting in a terminal tab and gets your prompt once its prompt box shows.{}",
            if opening.reports { REPORTS } else { "" },
        ),
    });
    if let (Some(spec), Some(fields)) = (&opening.group, answer.as_object_mut()) {
        fields.insert("group".into(), spec.id.clone().into());
        fields.insert("groupPolicy".into(), spec.policy.as_str().into());
        fields.insert("groupTimeoutMs".into(), spec.timeout_ms.into());
    }
    Ok(woken_by_answers(answer, reports))
}
