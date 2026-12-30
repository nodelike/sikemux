use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_wire::protocol::{ChatLaunch, Event};

use super::super::caller::text_param;
use super::super::chat;
use super::super::hosts::spawn::Hired;
use super::super::launching;
use super::super::messages;
use super::super::names::{Adopted, Worker};
use super::super::saved::{self, Saved};
use super::super::workspace::{LauncherId, Lead, Paid};
use super::super::worktree::agent::Unclaimed;
use super::super::worktree::{self, AgentWorktree};
use super::super::Core;
use super::{
    hire_held, lead_of, open, woken_by_answers, MAX_BRANCH_BYTES, MAX_MODEL_CHARS,
    MAX_PROMPT_BYTES, MAX_REPO_BYTES, MAX_TITLE_CHARS,
};
use crate::cli::protocol::HarnessRequest;
use crate::launch::PermissionMode;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;

pub(crate) const DEFAULT_MAX_SPAWN_DEPTH: usize = 2;
pub(crate) const READ_ONLY_MAX_SPAWN_DEPTH: usize = 3;

pub(crate) fn is_read_only_worker(params: &Value, own_checkout: bool) -> bool {
    if own_checkout {
        return false;
    }
    if params.get("readOnly").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let Some(role) = params.get("role").and_then(Value::as_str) else {
        return false;
    };
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "research"
            | "leaf"
            | "sweep"
            | "shard"
            | "research-leaf"
            | "verify"
            | "independent-grade"
            | "audit"
            | "compliance"
            | "fact-check"
            | "factcheck"
            | "check"
            | "review"
            | "reviewer"
            | "qa"
            | "grade"
            | "grader"
            | "scout"
            | "explore"
            | "readonly"
            | "read-only"
            | "read_only"
    )
}

pub(crate) fn check_spawn_depth(
    core: &Core,
    lead_id: &str,
    read_only: bool,
) -> Result<usize, String> {
    let next_depth = core.names().leads_of(lead_id).len() + 1;
    let max_depth = if read_only {
        READ_ONLY_MAX_SPAWN_DEPTH
    } else {
        DEFAULT_MAX_SPAWN_DEPTH
    };
    if next_depth > max_depth {
        return Err(format!(
            "spawn depth {next_depth} exceeds max_spawn_depth ({max_depth} for {} workers); finish the work yourself or ask your lead to delegate",
            if read_only { "read-only" } else { "standard" }
        ));
    }
    Ok(next_depth)
}

pub(super) fn own_checkout(params: &Value) -> Result<bool, String> {
    match params.get("checkout") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(checkout)) if checkout == "own" => Ok(true),
        Some(Value::String(checkout)) if checkout == "shared" => Ok(false),
        Some(_) => Err("checkout must be own or shared".into()),
    }
}

pub(super) fn default_worker_effort(provider: &str, model: Option<&str>) -> Option<String> {
    match provider {
        "antigravity" => model
            .is_none_or(|model| model == "gemini-4-neon")
            .then(|| "medium".to_owned()),
        "claude" | "codex" => Some("medium".to_owned()),
        _ => None,
    }
}

pub(super) fn effort_param(params: &Value, provider: &str) -> Result<Option<String>, String> {
    let Some(effort) = text_param(params, "effort", 32)? else {
        return Ok(None);
    };
    let efforts = crate::agent_catalog::agent(provider)
        .map(|agent| agent.efforts)
        .unwrap_or_default();
    crate::agent_accounts::defaults::clean_effort(provider, effort)
        .map(Some)
        .ok_or_else(|| match efforts.is_empty() {
            true => format!("{provider} takes no effort; leave effort out"),
            false => format!("{provider} takes effort {}", efforts.join(", ")),
        })
}

/// Refuses unknown models up front before creating a worker whose first turn would fail.
/// Providers that have not offered a model list yet are not checked.
fn known_model(core: &Core, provider: &str, model: &str) -> Result<(), String> {
    let Some(picker) = super::super::chat::models_of(core, provider) else {
        return Ok(());
    };
    let catalog = crate::agent_catalog::agent(provider);
    let mut ids: Vec<&str> = (picker.choices.iter())
        .map(|choice| choice.value.as_str())
        .collect();
    for id in (catalog.iter()).flat_map(|agent| agent.models_since.iter().map(|since| since.model))
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let aliases = catalog.map(|agent| agent.commit_models).unwrap_or_default();
    let bare = model.split_once('[').map_or(model, |(bare, _)| bare);
    if ids.contains(&bare) || aliases.contains(&model) || aliases.contains(&bare) {
        return Ok(());
    }
    let meant = (picker.choices.iter())
        .find(|choice| choice.label.eq_ignore_ascii_case(model))
        .map(|choice| format!("; for {}, pass {}", choice.label, choice.value))
        .unwrap_or_default();
    let mut shown: Vec<&str> = picker
        .choices
        .iter()
        .filter(|choice| {
            !choice.superseded && !crate::launch::providers::routed_model(&choice.value)
        })
        .map(|choice| choice.value.as_str())
        .collect();
    if shown.is_empty() {
        shown = ids;
    }
    let listed = if shown.len() > 20 {
        let head: Vec<&str> = shown.iter().copied().take(12).collect();
        format!(
            "{} (+{} more; call agent_list with models: \"{provider}\" for the full list)",
            head.join(", "),
            shown.len() - head.len()
        )
    } else {
        shown.join(", ")
    };
    Err(format!(
        "{provider} has no model {model}{meant}. Pass one of its ids: {listed}"
    ))
}

fn carry_uncommitted(params: &Value) -> Result<bool, String> {
    match params.get("uncommitted") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(carry)) => Ok(*carry),
        Some(_) => Err("uncommitted must be a boolean".into()),
    }
}

pub(super) fn reports_back(params: &Value) -> Result<bool, String> {
    match params.get("report") {
        None | Some(Value::Null) => Ok(true),
        Some(Value::Bool(reports)) => Ok(*reports),
        Some(_) => Err("report must be a boolean".into()),
    }
}

pub(crate) fn checkout_branch(explicit: Option<&str>, title: Option<&str>, prompt: &str) -> String {
    match explicit.map(str::trim).filter(|branch| !branch.is_empty()) {
        Some(branch) => branch.to_owned(),
        None => worktree::branch_for_task(title, prompt),
    }
}

pub(super) fn task_title(params: &Value) -> Result<String, String> {
    match text_param(params, "title", MAX_TITLE_CHARS * 4)?.map(str::trim) {
        Some(title) if !title.is_empty() && title.chars().count() <= MAX_TITLE_CHARS => {
            Ok(title.to_owned())
        }
        Some(title) if !title.is_empty() => Err(format!(
            "title is {} characters; keep it to {MAX_TITLE_CHARS}, such as \"Fix the cart total\"",
            title.chars().count()
        )),
        _ => Err("title must name the task in a few words, such as \"Fix the cart total\"".into()),
    }
}

pub(super) enum Opened {
    New(Box<Started>),
    AlreadyOpen(String, Option<String>),
}

pub(super) struct Started {
    pub(super) agent_id: String,
    pub(super) name: String,
    pub(super) provider: String,
    pub(super) model: Option<String>,
    pub(super) paid_by: Option<String>,
    pub(super) role: Option<String>,
    pub(super) routed_because: Option<String>,
    pub(super) failover_from: Option<String>,
    pub(super) lead_name: String,
    pub(super) lead_cli: String,
    pub(super) reports: bool,
    pub(super) group: Option<messages::group::GroupSpec>,
    pub(super) chat: Arc<chat::Chat>,
    pub(super) checkout: Option<Box<AgentWorktree>>,
}

pub(crate) struct ForHost {
    pub agent_id: String,
    pub name: String,
    pub lead_id: String,
    pub lead_name: String,
    pub lead_cli: String,
    pub mode: Option<String>,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub title: Option<String>,
    pub reports: bool,
    pub cwd: PathBuf,
    pub prompt: String,
    pub launcher: Option<String>,
    pub resume: Option<Saved>,
    pub dynamic_tail: Option<String>,
    pub read_only: bool,
}

pub(crate) fn start_for_host(core: &Arc<Core>, plan: ForHost) -> Result<Value, String> {
    if let Some(reason) = crate::server::yolo_policy::refuses_agent(core, &plan.cwd, &plan.provider)
    {
        return Err(reason);
    }
    let parsed_mode = plan
        .mode
        .as_deref()
        .map(PermissionMode::parse)
        .transpose()?;
    if plan.read_only && parsed_mode == Some(PermissionMode::Bypass) {
        return Err("read-only remote workers cannot run with permission mode bypass".into());
    }
    let project = core.workspaces().project_of(&plan.cwd);
    let has_local_project = core.workspaces().project_by_path_or_id(&project).is_some();
    let effective_mode = match parsed_mode {
        Some(mode) => Some(crate::server::workspace::clamp_for_provider(
            &plan.provider,
            mode,
        )),
        None if !has_local_project => Some(PermissionMode::WorkspaceWrite),
        None => None,
    };
    let dynamic_tail = plan.dynamic_tail.or_else(|| {
        super::context::compute_spawn_context_sync(
            core,
            &project,
            &plan.agent_id,
            plan.title.as_deref().unwrap_or(""),
            &plan.prompt,
        )
        .dynamic_tail
    });
    let one_at_a_time = core.harness().spawning.one_at_a_time();
    let lead = Lead {
        provider: String::new(),
        launch: None,
        launcher: plan.launcher.clone(),
        permission_mode: effective_mode,
    };
    let resumed_profile = plan
        .resume
        .as_ref()
        .and(plan.launcher.as_deref())
        .and_then(|id| LauncherId::parse(id).account);
    let (mut launch, launcher) = worker_launch_with_resumed_profile(
        core,
        &lead,
        &plan.provider,
        &plan.cwd,
        plan.model.clone(),
        Paid::By(None),
        resumed_profile,
    )?;
    if let Some(effort) = plan.effort.clone() {
        launch.effort = Some(effort);
    } else if plan.resume.is_none() && launch.effort.is_none() {
        launch.effort = default_worker_effort(&plan.provider, launch.model.as_deref());
    }
    if let Some(saved) = &plan.resume {
        saved::same_account(&plan.provider, &launch, saved)?;
        launch.resume_id = Some(saved.session_id.clone());
    }
    let project = core.workspaces().project_of(&launch.cwd);
    let (clamped_mode, clamp_reason) = crate::server::yolo_policy::enforce_launch_for_project(
        core,
        Some(&project),
        &launch.cwd,
        launch.permission_mode,
        &launch.provider,
    );
    let clamped_mode = if plan.read_only && clamped_mode == PermissionMode::Bypass {
        PermissionMode::WorkspaceWrite
    } else {
        clamped_mode
    };
    launch.permission_mode = clamped_mode;
    let clamp_notice = clamp_notice(clamped_mode, clamp_reason.as_deref());
    let named = core.names().adopt(
        Adopted {
            agent_id: &plan.agent_id,
            name: &plan.name,
            project,
            parent: Some(&plan.lead_id),
            provider: &plan.provider,
            reports: plan.reports,
            task: plan.title.as_deref(),
        },
        open(core),
    );
    launch.agent_id = plan.agent_id.clone();
    let model = launch.model.clone();
    let chat = chat::begin_worker(core, launch, &plan.lead_id, launcher, clamp_notice).map_err(
        |error| {
            core.names().forget(&plan.agent_id);
            error.to_string()
        },
    )?;
    drop(one_at_a_time);
    if let Some(title) = plan.title {
        chat.feed.set_title(&title);
        super::super::workspace::retitle(core, &plan.agent_id, Some(title), false);
    }
    core.changed(What::Event(&Event::ChatBegun {
        chat: Box::new(chat.info()),
    }));
    core.changed(What::View);
    let answer = json!({
        "agentId": plan.agent_id,
        "name": named.name,
        "cli": plan.provider,
        "model": model,
    });
    let started = Started {
        agent_id: plan.agent_id,
        name: named.name,
        provider: plan.provider,
        model,
        paid_by: None,
        role: None,
        routed_because: None,
        failover_from: None,
        lead_name: plan.lead_name,
        lead_cli: plan.lead_cli,
        reports: plan.reports,
        group: None,
        chat,
        checkout: None,
    };
    let reports = started.reports;
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        hand_task(&core, started, plan.prompt, dynamic_tail).await
    });
    Ok(woken_by_answers(answer, reports))
}

pub(super) fn start(
    core: &Arc<Core>,
    request: &HarnessRequest,
    resume: Option<&Saved>,
    hired: Option<&Hired>,
    resolved_role: Option<&super::super::role_routing::ResolvedRole>,
    group_registered: bool,
    mut batch_slot: Option<messages::group::PendingBatchSlot>,
) -> Result<Opened, String> {
    let lead_id = request
        .agent_id
        .clone()
        .ok_or("agent_spawn needs the calling agent's id")?;
    let params = &request.params;
    let explicit_cli = text_param(params, "cli", 64)?.map(|cli| cli.trim().to_lowercase());
    let explicit_model =
        text_param(params, "model", MAX_MODEL_CHARS)?.map(|model| model.trim().to_owned());
    let explicit_provider = text_param(params, "provider", 64)?.map(|id| id.trim().to_owned());
    let cli = explicit_cli.or_else(|| resolved_role.map(|role| role.cli.clone()));
    let model = explicit_model.or_else(|| resolved_role.and_then(|role| role.model.clone()));
    let named_provider = explicit_provider
        .or_else(|| resolved_role.and_then(|role| role.provider.clone()))
        .or_else(|| {
            let providers = core.workspaces().providers()?;
            Some(providers.routing(model.as_deref()?)?.id.clone())
        });
    let reports = reports_back(params)?;
    let group = messages::group::parse_group_spec(params)?;
    let task = task_title(params)?;
    let own = own_checkout(params)?;
    if resume.is_none() {
        check_spawn_depth(core, &lead_id, is_read_only_worker(params, own))?;
    }
    if own && resume.is_some() {
        return Err("resume reopens a session where it ran; leave checkout out".into());
    }
    let uncommitted = carry_uncommitted(params)?;
    if uncommitted && resume.is_some() {
        return Err("resume reopens a session where it ran; leave uncommitted out".into());
    }
    if uncommitted && !own && text_param(params, "host", 200)?.is_none() {
        return Err(
            "uncommitted carries uncommitted work into an own checkout or remote host; pass checkout: \"own\" or host too"
                .into(),
        );
    }
    let branch = text_param(params, "branch", MAX_BRANCH_BYTES)?.map(str::trim);
    if branch.is_some() && !own {
        return Err(
            "branch names the branch of an own checkout; pass checkout: \"own\" too".into(),
        );
    }
    let repo = text_param(params, "repo", MAX_REPO_BYTES)?
        .map(str::trim)
        .filter(|repo| !repo.is_empty());
    if repo.is_some() && resume.is_some() {
        return Err("resume reopens a session where it ran; leave repo out".into());
    }
    let resume_lock = resume.map(|saved| {
        core.harness()
            .spawning
            .resume_lock(&saved.cli, &saved.session_id)
    });
    let _resume_guard = resume_lock
        .as_ref()
        .map(|lock| sikemux_process::sync::Locked::locked(&**lock));
    if let Some((agent_id, name)) =
        resume.and_then(|saved| saved::open_now(core, &saved.cli, &saved.session_id))
    {
        return Ok(Opened::AlreadyOpen(agent_id, name));
    }
    let (lead, lead_cwd) = lead_of(core, &lead_id, &request.project)?;
    let (target_cwd, target_project) = target_project_cwd(core, &lead_id, request, lead_cwd)?;
    let was = resume.and_then(|saved| {
        let agent_id = (core.names()).returning_id(Some(&saved.cli), &saved.session_id, open(core));
        core.workspaces().closed_agent(&agent_id)
    });
    let resumed_branch =
        (was.as_ref()).and_then(|was| Some(was.worktree.as_ref()?.branch.as_str()));
    let resumed = resume
        .map(|saved| worktree::agent::resumed_in(&saved.project, resumed_branch))
        .transpose()?;
    let cwd = resumed
        .as_ref()
        .map_or(target_cwd, |resumed| resumed.cwd.clone());
    let project_info = core.workspaces().project_by_path_or_id(&target_project);
    let target_repo = resolve_spawn_repo(project_info.as_ref(), &cwd, repo, own)?;
    // When a canonical repository checkout is shared across multiple open projects (refcount > 1),
    // automatically isolate spawned workers in a worktree instead of editing the shared checkout.
    let shared_repo = resume.is_none() && !own && is_shared_main_checkout(core, &target_repo);
    let own = own || shared_repo;
    let (mut checkout, cwd) = if own {
        let prompt = text_param(params, "prompt", MAX_PROMPT_BYTES)?.unwrap_or_default();
        let branch = checkout_branch(branch, Some(&task), prompt);
        let (checkout, tree_cwd) =
            worktree::agent::cut_or_snapshot_with(&target_repo, &cwd, &branch, uncommitted)?;
        (Unclaimed(Some(checkout)), tree_cwd)
    } else {
        (Unclaimed(None), target_repo)
    };
    let one_at_a_time = core.harness().spawning.one_at_a_time();
    if let Some((agent_id, name)) =
        resume.and_then(|saved| saved::open_now(core, &saved.cli, &saved.session_id))
    {
        return Ok(Opened::AlreadyOpen(agent_id, name));
    }
    let helper = core.workspaces().helper().filter(|helper| {
        resume.is_none()
            && resolved_role.is_none()
            && model.is_none()
            && named_provider.is_none()
            && cli.as_ref().is_none_or(|cli| *cli == helper.agent)
    });
    let provider = resume
        .map(|saved| saved.cli.clone())
        .or(cli)
        .or_else(|| helper.as_ref().map(|helper| helper.agent.clone()))
        .or_else(|| lead.cli().map(str::to_owned))
        .ok_or("cli must name the agent to start, such as claude or codex")?;
    if let Some(reason) = crate::server::yolo_policy::refuses_agent(core, &cwd, &provider) {
        return Err(reason);
    }
    if let (Some(model), None) = (&model, &named_provider) {
        known_model(core, &provider, model)?;
    }
    let (model, paid) = match (helper, named_provider) {
        (_, Some(id)) => (model, Paid::By(Some(id))),
        (Some(helper), None) => (helper.model, Paid::By(helper.provider)),
        (None, None) => (model, Paid::AsLead),
    };
    let as_lead = matches!(paid, Paid::AsLead);
    let resumed_profile = resume.and_then(|saved| {
        was.as_ref()
            .and_then(|was| was.profile_id.clone())
            .or_else(|| {
                let agent_id =
                    (core.names()).returning_id(Some(&saved.cli), &saved.session_id, open(core));
                core.names().ran_session(&agent_id)?.profile
            })
    });
    let (mut launch, mut launcher) = worker_launch_with_resumed_profile(
        core,
        &lead,
        &provider,
        &cwd,
        model,
        paid,
        resumed_profile.as_deref(),
    )?;
    let route = launch.model_provider.as_deref();
    if let Some(why) = super::super::org_routes::refused(core, &cwd, route, launch.model.as_deref())
    {
        if !as_lead {
            return Err(why);
        }
        (launch, launcher) = worker_launch_with_resumed_profile(
            core,
            &lead,
            &provider,
            &cwd,
            None,
            Paid::By(None),
            resumed_profile.as_deref(),
        )?;
    }
    if resume.is_none() && launch.model_provider.is_none() {
        place_worker(core, &provider, &cwd, &mut launch, &mut launcher);
    } else if let Some(profile) = resumed_profile
        .as_deref()
        .filter(|_| launch.model_provider.is_none())
    {
        restore_resumed_account(core, &provider, &cwd, profile, &mut launch, &mut launcher)?;
    }
    if let Some(was) = &was {
        launch.effort = was.effort.clone();
    }
    let (clamped_mode, clamp_reason) = crate::server::yolo_policy::enforce_launch_for_project(
        core,
        Some(&target_project),
        &launch.cwd,
        launch.permission_mode,
        &launch.provider,
    );
    launch.permission_mode = clamped_mode;
    let clamp_notice = clamp_notice(clamped_mode, clamp_reason.as_deref());
    if let Some(effort) = effort_param(params, &provider)? {
        launch.effort = Some(effort);
    } else if let Some(role_effort) = resolved_role
        .and_then(|role| role.effort.as_deref())
        .and_then(|effort| crate::agent_accounts::defaults::clean_effort(&provider, effort))
    {
        launch.effort = Some(role_effort);
    } else if resume.is_none() && launch.effort.is_none() {
        launch.effort = default_worker_effort(&provider, launch.model.as_deref());
    }
    if let Some(saved) = resume {
        saved::same_account(&provider, &launch, saved)?;
    }
    launch.resume_id = resume.map(|saved| saved.session_id.clone());
    let project = target_project.clone();
    let (agent_id, named) = match hired {
        Some(hired) => {
            let named = core.names().adopt(
                Adopted {
                    agent_id: &hired.agent_id,
                    name: &hired.name,
                    project,
                    parent: Some(&lead_id),
                    provider: &provider,
                    reports,
                    task: Some(&task),
                },
                open(core),
            );
            (hired.agent_id.clone(), named)
        }
        None => {
            let agent_id = match resume {
                Some(saved) => {
                    (core.names()).returning_id(Some(&saved.cli), &saved.session_id, open(core))
                }
                None => crate::server::names::new_agent_id(),
            };
            let named = hire_held(
                core,
                Worker {
                    agent_id: &agent_id,
                    lead: &lead_id,
                    project: Some(project),
                    provider: &provider,
                    session: resume.map(|saved| saved.session_id.as_str()),
                    reports,
                    task: Some(&task),
                },
            )?;
            (agent_id, named)
        }
    };
    launch.agent_id = agent_id.clone();
    let model = launch.model.clone();
    let paid_by = launch.model_provider.clone();
    let chat =
        chat::begin_worker(core, launch, &lead_id, launcher, clamp_notice).map_err(|error| {
            core.names().forget(&agent_id);
            error.to_string()
        })?;
    drop(one_at_a_time);
    drop(_resume_guard);
    if let Some(tree) = &checkout.0 {
        let owner_project_id = project_info
            .as_ref()
            .map(|info| info.id.as_str())
            .unwrap_or(&target_project);
        worktree::agent::stamp_owner(&tree.path, owner_project_id, &agent_id, &tree.repo);
        worktree::agent::warm_up(tree);
    }
    let own_tree = (checkout.0.as_ref()).or_else(|| resumed.as_ref()?.worktree.as_ref());
    if own_tree.is_some() || group.is_some() {
        let claimed_tree = own_tree.map(|checkout| {
            let mut checkout = checkout.clone();
            super::super::ports::checkout::claim(core, &mut checkout);
            checkout
        });
        let group_id = group.as_ref().map(|spec| spec.id.clone());
        let kept = core.workspaces().edit_agent(&agent_id, |agent| {
            if let Some(checkout) = claimed_tree {
                agent.worktree = Some(checkout);
            }
            if let Some(id) = group_id {
                agent.group = Some(id);
            }
        });
        if let Err(error) = kept {
            eprintln!("sikemux core: a worker's metadata was not kept on its record: {error}");
        }
    }
    if reports && !group_registered {
        if let Some(spec) = &group {
            messages::group::register_member_with_slot(
                core,
                &lead_id,
                &agent_id,
                &named.name,
                spec,
                batch_slot.take(),
            );
        }
    }
    if let Some(was) = was {
        launching::put_back(core, was);
    }
    super::super::workspace::retitle(core, &agent_id, Some(task), false);
    core.changed(What::Event(&Event::ChatBegun {
        chat: Box::new(chat.info()),
    }));
    core.changed(What::View);
    let lead_name = core
        .names()
        .name(&lead_id)
        .unwrap_or_else(|| lead_id.clone());
    Ok(Opened::New(Box::new(Started {
        agent_id,
        name: named.name,
        provider,
        model,
        paid_by,
        role: resolved_role.map(|role| role.role.clone()),
        routed_because: resolved_role.map(|role| role.routed_because.clone()),
        failover_from: resolved_role.and_then(|role| role.failover_from.clone()),
        lead_name,
        lead_cli: lead.cli_word().to_owned(),
        reports,
        group,
        chat,
        checkout: (checkout.0.take())
            .or_else(|| resumed.filter(|resumed| resumed.made_again)?.worktree)
            .map(Box::new),
    })))
}

/// Only a Space @Chief can pass `project` to target another project, and only within its Space.
pub(crate) fn target_project_cwd(
    core: &Core,
    lead_id: &str,
    request: &HarnessRequest,
    lead_cwd: PathBuf,
) -> Result<(PathBuf, String), String> {
    let default_project = super::super::caller::project_of(core, request);
    let Some(raw) = text_param(&request.params, "project", MAX_REPO_BYTES)?.map(str::trim) else {
        return Ok((lead_cwd, default_project));
    };
    if raw.is_empty() {
        return Ok((lead_cwd, default_project));
    }
    let resolved_raw =
        sikemux_process::files::real_path(Path::new(raw)).unwrap_or_else(|_| PathBuf::from(raw));
    if let Some(space) = core.workspaces().space_of_chief(lead_id) {
        let members = super::super::project_mgmt::scoped_projects_for_space(core, &space);
        if let Some(exact) = members.iter().find(|project| {
            project.id == raw
                || project.path == Path::new(raw)
                || project.path == resolved_raw
                || project.path.to_string_lossy() == raw
                || project.org_project.as_ref().is_some_and(|link| {
                    link.org_project_id == raw || link.slug.eq_ignore_ascii_case(raw)
                })
        }) {
            return Ok((
                exact.path.clone(),
                exact.path.to_string_lossy().into_owned(),
            ));
        }
        let by_name: Vec<_> = members
            .iter()
            .filter(|project| project.name.eq_ignore_ascii_case(raw))
            .collect();
        return match by_name.as_slice() {
            [only] => Ok((only.path.clone(), only.path.to_string_lossy().into_owned())),
            [] => Err(format!(
                "Project \"{raw}\" is not in the {} space; Space @Chief can only spawn workers in projects belonging to its space.",
                space.name
            )),
            many => {
                let paths: Vec<String> = many
                    .iter()
                    .map(|p| p.path.to_string_lossy().into_owned())
                    .collect();
                Err(format!(
                    "More than one project in {} is named \"{raw}\": {}. Pass its path or project id.",
                    space.name,
                    paths.join(", ")
                ))
            }
        };
    }
    let own = core.workspaces().projects().into_iter().find(|project| {
        (project.id == default_project || project.path.to_string_lossy() == default_project)
            && (project.id == raw
                || project.path == Path::new(raw)
                || project.path == resolved_raw
                || project.name.eq_ignore_ascii_case(raw))
    });
    match own {
        Some(project) => Ok((
            project.path.clone(),
            project.path.to_string_lossy().into_owned(),
        )),
        None => {
            Err("Only a Space @Chief can pass project to spawn a worker in another project.".into())
        }
    }
}

fn clamp_notice(clamped_mode: PermissionMode, reason: Option<&str>) -> Option<Value> {
    let reason = reason?;
    let subtitle = match clamped_mode {
        PermissionMode::Auto => "Running in Auto approval mode.",
        _ => "Running in standard approval mode.",
    };
    Some(sikemux_fold::update::notice(
        "warning",
        reason,
        Some(subtitle),
    ))
}

/// Clamps viewer or inactive org-project spawns to `WorkspaceWrite` whether looked up by path or id.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn clamp_org_project_permission(
    core: &Core,
    project_key: &str,
    cwd: &Path,
    permission_mode: &mut PermissionMode,
) -> Option<String> {
    if *permission_mode <= PermissionMode::WorkspaceWrite {
        return None;
    }
    let reason =
        crate::server::yolo_policy::org_project_clamp_reason(core, Some(project_key), cwd)?;
    eprintln!(
        "sikemux core: clamped worker permission mode from {} to {} ({reason})",
        permission_mode.as_str(),
        PermissionMode::WorkspaceWrite.as_str()
    );
    *permission_mode = PermissionMode::WorkspaceWrite;
    Some(reason)
}

/// Moves a new worker off its lead's account when smart accounts place it elsewhere or that
/// account cannot run in `cwd` or is out of quota.
fn place_worker(
    core: &Core,
    provider: &str,
    cwd: &Path,
    launch: &mut ChatLaunch,
    launcher: &mut Option<String>,
) {
    let book = core.workspaces().accounts().unwrap_or_default();
    let smart = book.smart_for(provider);
    if !smart && crate::agent_accounts::by_hand(provider) {
        return;
    }
    let accounts = (book.clone().with_built_ins().profiles.iter())
        .filter(|profile| profile.provider == provider)
        .count();
    if accounts < 2 {
        return;
    }
    let model = launching::model_of(core, &book, provider, launch.model.clone());
    let placing = super::super::agent_accounts::Placing {
        model: model.clone(),
        person: false,
        cwd: Some(cwd.to_path_buf()),
    };
    let folder = crate::launch::named_account(provider, &launch.env);
    let current = (sikemux_agents::agent_accounts::account_in(&book, provider, folder)
        .map(|profile| profile.id))
    .or_else(|| launch.account.as_ref().map(|account| account.id.clone()))
    .unwrap_or_else(|| book.chosen(provider));
    let placed = smart
        .then(|| super::super::agent_accounts::placement(&book, provider, &placing, |_| true))
        .flatten();
    let Some(placed) = placed.or_else(|| {
        let stuck = !sikemux_agents::agent_accounts::can_keep(&book, provider, &current, cwd)
            || super::super::agent_accounts::is_full(&book, provider, &current, model.as_deref());
        stuck
            .then(|| super::super::agent_accounts::with_quota(&book, provider, &placing))
            .flatten()
    }) else {
        return;
    };
    let id = LauncherId::on(provider, &placed.id).to_string();
    if placed.id == current && launcher.as_deref() == Some(id.as_str()) {
        return;
    }
    let Ok(picked) = core.workspaces().launcher(&id) else {
        return;
    };
    if picked.id != id || picked.refusal().is_some() {
        return;
    }
    let Ok(program) = super::super::workspace::still_there(&picked) else {
        return;
    };
    let Ok(mut rebuilt) =
        core.workspaces()
            .chat_launch(&picked, program, cwd, None, launch.model.clone())
    else {
        return;
    };
    rebuilt.permission_mode = launch.permission_mode;
    *launch = rebuilt;
    *launcher = Some(id);
}

fn current_account_of(core: &Core, provider: &str, launch: &ChatLaunch) -> Option<String> {
    let book = core.workspaces().accounts().unwrap_or_default();
    let folder = crate::launch::named_account(provider, &launch.env);
    (sikemux_agents::agent_accounts::account_in(&book, provider, folder).map(|profile| profile.id))
        .or_else(|| launch.account.as_ref().map(|account| account.id.clone()))
        .or_else(|| folder.is_none().then(|| book.chosen(provider)))
}

/// Resolves the launcher for a resumed worker's original account profile.
/// Returns `Ok(None)` if that profile was removed from the host (allowing graceful fallback),
/// or `Err(refusal)` if it still exists on the host but is refused (never silently switching
/// accounts).
fn resumed_profile_launcher(
    core: &Core,
    provider: &str,
    profile: &str,
) -> Result<Option<crate::server::workspace::Launcher>, String> {
    let id = LauncherId::on(provider, profile).to_string();
    let Ok(picked) = core.workspaces().launcher(&id) else {
        return Ok(None);
    };
    if picked.id != id {
        return Ok(None);
    }
    if let Some(refusal) = picked.refusal() {
        return Err(refusal);
    }
    Ok(Some(picked))
}

/// Resolves a resumed worker's original profile before `worker_launch` so manual-mode refusal on
/// an unrelated selected account does not block resuming on a healthy original profile, and a
/// refused original profile surfaces its refusal instead of silently falling back.
fn worker_launch_with_resumed_profile(
    core: &Core,
    lead: &Lead,
    provider: &str,
    cwd: &Path,
    model: Option<String>,
    paid: Paid,
    resumed_profile: Option<&str>,
) -> Result<(ChatLaunch, Option<String>), String> {
    let same = lead.provider == provider;
    let lead_own = lead.launch.as_ref().filter(|_| same);
    let lead_route = lead_own.and_then(|own| own.model_provider.clone());
    let route = match &paid {
        Paid::AsLead => lead_route.clone(),
        Paid::By(route) => route.clone(),
    };
    if let Some(profile) = resumed_profile.filter(|_| route.is_none()) {
        if let Some(picked) = resumed_profile_launcher(core, provider, profile)? {
            let as_lead = route == lead_route;
            let model = model.or_else(|| {
                lead_own
                    .filter(|_| as_lead)
                    .and_then(|own| own.model.clone())
            });
            let program = super::super::workspace::still_there(&picked)?;
            let mut launch = core
                .workspaces()
                .chat_launch(&picked, program, cwd, None, model)?;
            let mode = lead
                .permission_mode
                .or_else(|| lead_own.map(|own| own.permission_mode))
                .unwrap_or(picked.permission_mode);
            launch.permission_mode = crate::server::workspace::clamp_for_provider(provider, mode);
            return Ok((launch, Some(picked.id)));
        }
    }
    core.workspaces()
        .worker_launch(lead, provider, cwd, model, paid)
}

/// Keeps a resumed worker on the account profile it originally ran on when that launcher is still
/// offered, instead of inheriting its lead's current account or the selected default.
fn restore_resumed_account(
    core: &Core,
    provider: &str,
    cwd: &Path,
    profile: &str,
    launch: &mut ChatLaunch,
    launcher: &mut Option<String>,
) -> Result<(), String> {
    let Some(picked) = resumed_profile_launcher(core, provider, profile)? else {
        return Ok(());
    };
    let id = picked.id.clone();
    let current = current_account_of(core, provider, launch);
    if current.as_deref() == Some(profile) && launcher.as_deref() == Some(id.as_str()) {
        return Ok(());
    }
    let program = super::super::workspace::still_there(&picked)?;
    let mut rebuilt =
        core.workspaces()
            .chat_launch(&picked, program, cwd, None, launch.model.clone())?;
    rebuilt.permission_mode = launch.permission_mode;
    *launch = rebuilt;
    *launcher = Some(id);
    Ok(())
}

fn cwd_matches_repo(cwd: &Path, repo_path: &Path) -> bool {
    let real_cwd = sikemux_process::files::real_path(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let real_repo =
        sikemux_process::files::real_path(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    if real_cwd.starts_with(&real_repo) {
        return true;
    }
    crate::git::main_checkout(&real_cwd)
        .and_then(|main| sikemux_process::files::real_path(&main).ok().or(Some(main)))
        .is_some_and(|main| main == real_repo)
}

fn is_shared_main_checkout(core: &Core, target: &Path) -> bool {
    if !target.is_dir() {
        return false;
    }
    let repo_root = sikemux_process::files::repo_root(target)
        .map(Path::to_path_buf)
        .or_else(|| crate::git::main_checkout(target));
    let Some(root) = repo_root else {
        return false;
    };
    let main = crate::git::main_checkout(&root).unwrap_or(root.clone());
    // If target is already inside a linked worktree, it is already isolated.
    let real_root = sikemux_process::files::real_path(&root).unwrap_or(root);
    let real_main = sikemux_process::files::real_path(&main).unwrap_or(main);
    if real_root != real_main {
        return false;
    }
    core.workspaces().is_shared_repo(&real_main)
}

/// Resolves the working directory / repository root for `agent_spawn` under `0/1/N`-repo projects.
///
/// - When `repo` is given: resolves against `project.repos` (id, path, name, basename), with a
///   fallback to `cwd.join(repo)` when that subfolder is a git repo. Errors clearly if a 0-repo
///   project has no matching repo or if the matched repo is not cloned locally yet.
/// - When `repo` is omitted and `own == true`:
///   - `0 local repos`: returns `cwd` so `cut_or_snapshot_with` creates a clean folder snapshot.
///   - `1 local repo`: targets that single attached repo (or `cwd` if already inside it).
///   - `N > 1 local repos`: targets `cwd` if already inside one of the attached repos, otherwise
///     returns an ambiguity error listing every attached repository.
/// - When `repo` is omitted and `own == false`: returns `cwd` directly with zero git assumptions.
pub(crate) fn resolve_spawn_repo(
    project: Option<&sikemux_view::workspace::ProjectInfo>,
    cwd: &Path,
    repo: Option<&str>,
    own: bool,
) -> Result<PathBuf, String> {
    if let Some(spec) = repo {
        if let Some(info) = project {
            if info.has_repos() {
                match info.resolve_repo(spec) {
                    Ok(attached) => {
                        if let Some(path) = attached
                            .path
                            .as_ref()
                            .filter(|p| p.is_dir() && crate::git::is_git_repo(p))
                        {
                            return Ok(path.clone());
                        }
                        return Err(format!(
                            "repository \"{}\" is attached to project \"{}\" but not cloned locally yet",
                            attached.name, info.name
                        ));
                    }
                    Err(err) => {
                        let candidate = cwd.join(spec);
                        if !Path::new(spec).is_absolute()
                            && candidate.is_dir()
                            && crate::git::is_git_repo(&candidate)
                        {
                            return Ok(candidate);
                        }
                        return Err(err);
                    }
                }
            }
            let candidate = cwd.join(spec);
            if candidate.is_dir() && crate::git::is_git_repo(&candidate) {
                return Ok(candidate);
            }
            return Err(format!(
                "project \"{}\" has no attached repositories (requested repo \"{spec}\")",
                info.name
            ));
        }
        let candidate = cwd.join(spec);
        if candidate.is_dir() && crate::git::is_git_repo(&candidate) {
            return Ok(candidate);
        }
        return Err(format!(
            "repository \"{spec}\" was not found in {}",
            cwd.display()
        ));
    }

    if !own {
        return Ok(cwd.to_path_buf());
    }

    let Some(info) = project else {
        return Ok(cwd.to_path_buf());
    };
    let local: Vec<&Path> = info.local_repos().map(|(_, p)| p).collect();
    match local.as_slice() {
        [] => Ok(cwd.to_path_buf()),
        [only] => {
            if cwd_matches_repo(cwd, only) {
                Ok(cwd.to_path_buf())
            } else {
                Ok((*only).to_path_buf())
            }
        }
        many => {
            if many.iter().any(|attached| cwd_matches_repo(cwd, attached)) {
                Ok(cwd.to_path_buf())
            } else {
                Err(format!(
                    "project \"{}\" has {} attached repositories ({}); pass repo: \"<name>\" to choose which repository to branch from",
                    info.name,
                    many.len(),
                    info.repo_names_summary()
                ))
            }
        }
    }
}

pub(super) async fn hand_task(
    core: &Arc<Core>,
    started: Started,
    prompt: String,
    dynamic_tail: Option<String>,
) {
    let Started {
        agent_id,
        name,
        lead_name,
        lead_cli,
        reports,
        chat,
        checkout,
        ..
    } = started;
    let lead_id = chat.origin.started_by.clone().unwrap_or_default();
    if let Some(checkout) = checkout {
        let cwd = chat.launch.cwd.clone();
        if let Some(error) = worktree::agent::set_up(core, &checkout.repo, &cwd).await {
            messages::report_as(
                core,
                agent_id.clone(),
                Some(name.clone()),
                lead_id.clone(),
                format!("{name}'s own checkout is not fully set up: {error}"),
            )
            .await;
        }
    }
    chat.keep_task(&prompt);
    let failed = match chat::until_started(core, chat).await {
        Ok(_) => {
            let task = messages::task_with_tail(
                core,
                &agent_id,
                &lead_id,
                &lead_name,
                &lead_cli,
                reports,
                prompt,
                dynamic_tail,
            );
            match messages::hand_task(core, &agent_id, task).await {
                Ok(()) => return,
                Err(error) => error,
            }
        }
        Err(error) => error.to_string(),
    };
    let detail = format!("{name} did not start, so it never got your prompt: {failed}");
    if messages::group::fail_member(
        core,
        &agent_id,
        format!("failed to start: {failed}"),
        Some(detail.clone()),
    )
    .await
    {
        return;
    }
    messages::report_as(core, agent_id, Some(name.clone()), lead_id, detail).await;
}

#[cfg(test)]
mod resume_account_tests {
    use super::*;
    use crate::agent_accounts::status::AgentStatus;
    use crate::agent_accounts::{Book, Profile};
    use crate::launch::AgentSpec;
    use crate::server::workspace::Launcher;
    use crate::server::ServerCore;
    use std::collections::BTreeMap;

    fn two_antigravity_accounts(
        core: &Core,
        acct2_dir: &Path,
        smart: bool,
        builtin_status: Option<AgentStatus>,
        acct2_status: Option<AgentStatus>,
    ) {
        let mut selected = BTreeMap::new();
        selected.insert("antigravity".into(), "profile-1a212e8b79d".into());
        core.workspaces()
            .set_accounts(Book {
                profiles: vec![Profile {
                    id: "profile-1a212e8b79d".into(),
                    name: "Antigravity".into(),
                    provider: "antigravity".into(),
                    accent: "#4285f4".into(),
                    executable_path: None,
                    config_path: Some(acct2_dir.to_string_lossy().into_owned()),
                    environment_keys: Vec::new(),
                }],
                selected,
                smart,
                projects: BTreeMap::new(),
            })
            .unwrap();
        core.workspaces().set_launchers(vec![
            Launcher {
                id: "antigravity:builtin-antigravity".into(),
                label: "Antigravity".into(),
                agent: AgentSpec::new("antigravity"),
                permission_mode: PermissionMode::Bypass,
                status: builtin_status,
                program: Some("/usr/bin/true".into()),
            },
            Launcher {
                id: "antigravity:profile-1a212e8b79d".into(),
                label: "Antigravity".into(),
                agent: AgentSpec {
                    config_path: Some(acct2_dir.to_string_lossy().into_owned()),
                    ..AgentSpec::new("antigravity")
                },
                permission_mode: PermissionMode::Bypass,
                status: acct2_status,
                program: Some("/usr/bin/true".into()),
            },
        ]);
    }

    #[test]
    fn restore_resumed_account_keeps_workers_original_profile() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(dir.path()).unwrap();
        let acct2_dir = proj.join("acct2");
        two_antigravity_accounts(&core, &acct2_dir, true, None, None);

        let exhausted = core
            .workspaces()
            .launcher("antigravity:profile-1a212e8b79d")
            .unwrap();
        let mut launch = core
            .workspaces()
            .chat_launch(
                &exhausted,
                PathBuf::from("/usr/bin/true"),
                &proj,
                None,
                Some("gemini-4-neon".into()),
            )
            .unwrap();
        launch.permission_mode = PermissionMode::WorkspaceWrite;
        let mut launcher = Some("antigravity:profile-1a212e8b79d".to_owned());
        assert!(crate::launch::named_account("antigravity", &launch.env).is_some());

        restore_resumed_account(
            &core,
            "antigravity",
            &proj,
            "builtin-antigravity",
            &mut launch,
            &mut launcher,
        )
        .unwrap();
        assert_eq!(launcher.as_deref(), Some("antigravity:builtin-antigravity"));
        assert_eq!(
            crate::launch::named_account("antigravity", &launch.env),
            None
        );
        assert_eq!(launch.permission_mode, PermissionMode::WorkspaceWrite);
        assert_eq!(launch.model.as_deref(), Some("gemini-4-neon"));
    }

    #[test]
    fn restore_resumed_account_rebuilds_when_launcher_is_stale_after_lead_moved_accounts() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(dir.path()).unwrap();
        let acct2_dir = proj.join("acct2");
        two_antigravity_accounts(&core, &acct2_dir, true, None, None);

        let acct2 = core
            .workspaces()
            .launcher("antigravity:profile-1a212e8b79d")
            .unwrap();
        let mut launch = core
            .workspaces()
            .chat_launch(
                &acct2,
                PathBuf::from("/usr/bin/true"),
                &proj,
                None,
                Some("gemini-4-neon".into()),
            )
            .unwrap();
        launch.permission_mode = PermissionMode::WorkspaceWrite;
        // Immutable Chat::origin.launcher stayed on builtin-antigravity after lead moved to acct2.
        let mut launcher = Some("antigravity:builtin-antigravity".to_owned());
        assert_eq!(
            crate::launch::named_account("antigravity", &launch.env),
            Some(acct2_dir.to_string_lossy().as_ref())
        );

        restore_resumed_account(
            &core,
            "antigravity",
            &proj,
            "builtin-antigravity",
            &mut launch,
            &mut launcher,
        )
        .unwrap();
        assert_eq!(launcher.as_deref(), Some("antigravity:builtin-antigravity"));
        assert_eq!(
            crate::launch::named_account("antigravity", &launch.env),
            None
        );
        assert_eq!(launch.permission_mode, PermissionMode::WorkspaceWrite);
        assert_eq!(launch.model.as_deref(), Some("gemini-4-neon"));
    }

    #[test]
    fn restore_resumed_account_surfaces_refusal_instead_of_falling_back_to_other_account() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(dir.path()).unwrap();
        let acct2_dir = proj.join("acct2");
        two_antigravity_accounts(
            &core,
            &acct2_dir,
            true,
            Some(AgentStatus::SignedOut { reason: None }),
            None,
        );

        let acct2 = core
            .workspaces()
            .launcher("antigravity:profile-1a212e8b79d")
            .unwrap();
        let mut launch = core
            .workspaces()
            .chat_launch(&acct2, PathBuf::from("/usr/bin/true"), &proj, None, None)
            .unwrap();
        let mut launcher = Some("antigravity:profile-1a212e8b79d".to_owned());

        let err = restore_resumed_account(
            &core,
            "antigravity",
            &proj,
            "builtin-antigravity",
            &mut launch,
            &mut launcher,
        )
        .unwrap_err();
        assert!(
            err.contains("signed out"),
            "expected refusal error, got: {err}"
        );

        let lead = Lead {
            provider: String::new(),
            launch: None,
            launcher: Some("antigravity:profile-1a212e8b79d".into()),
            permission_mode: Some(PermissionMode::WorkspaceWrite),
        };
        let err = worker_launch_with_resumed_profile(
            &core,
            &lead,
            "antigravity",
            &proj,
            None,
            Paid::By(None),
            Some("builtin-antigravity"),
        )
        .unwrap_err();
        assert!(
            err.contains("signed out"),
            "expected refusal error, got: {err}"
        );

        // If the original profile was deleted/removed from the host, graceful fallback remains ok.
        let (_, fallback_launcher) = worker_launch_with_resumed_profile(
            &core,
            &lead,
            "antigravity",
            &proj,
            None,
            Paid::By(None),
            Some("profile-deleted"),
        )
        .unwrap();
        assert_eq!(
            fallback_launcher.as_deref(),
            Some("antigravity:profile-1a212e8b79d")
        );
    }

    #[test]
    fn worker_launch_with_resumed_profile_ignores_refused_selected_account_in_manual_mode() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(dir.path()).unwrap();
        let acct2_dir = proj.join("acct2");
        // Manual mode (smart = false) with selected acct2 signed out, original builtin healthy.
        two_antigravity_accounts(
            &core,
            &acct2_dir,
            false,
            None,
            Some(AgentStatus::SignedOut { reason: None }),
        );

        let lead = Lead {
            provider: String::new(),
            launch: None,
            launcher: Some("antigravity:builtin-antigravity".into()),
            permission_mode: Some(PermissionMode::WorkspaceWrite),
        };
        let blocked = core
            .workspaces()
            .worker_launch(&lead, "antigravity", &proj, None, Paid::By(None))
            .unwrap_err();
        assert!(blocked.contains("signed out"));

        let (launch, launcher) = worker_launch_with_resumed_profile(
            &core,
            &lead,
            "antigravity",
            &proj,
            Some("gemini-4-neon".into()),
            Paid::By(None),
            Some("builtin-antigravity"),
        )
        .unwrap();
        assert_eq!(launcher.as_deref(), Some("antigravity:builtin-antigravity"));
        assert_eq!(
            crate::launch::named_account("antigravity", &launch.env),
            None
        );
        assert_eq!(launch.permission_mode, PermissionMode::WorkspaceWrite);
        assert_eq!(launch.model.as_deref(), Some("gemini-4-neon"));
    }
}
