//! What `agent_spawn` answers: an agent starting another as a full chat of
//! its own, or in a terminal the app opens, on its account and in its
//! permission mode, in a tab that does not move the person there. Each time
//! the new agent's turn ends, its final answer goes back to the agent that
//! started it.

mod context;
mod launch;
mod report;
mod terminal;

pub(crate) use super::chat::Ending;
pub(crate) use context::{
    attach_related_context, compute_spawn_context_sync, with_related_context,
};
pub(crate) use launch::{
    check_spawn_depth, checkout_branch, is_read_only_worker, start_for_host, target_project_cwd,
    ForHost,
};
#[cfg(test)]
pub(crate) use launch::{DEFAULT_MAX_SPAWN_DEPTH, READ_ONLY_MAX_SPAWN_DEPTH};
#[cfg(test)]
pub(crate) use report::quiet;
pub(super) use report::report_to_lead;
pub(crate) use report::terminal_turn_ended;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use crate::cli::protocol::HarnessRequest;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};

use super::caller::text_param;
use super::connection::blocking;
use super::hosts::spawn::{self as elsewhere, Hired};
use super::launching;
use super::messages;
use super::names::{AgentName, Worker};
use super::saved::{self, Saved};
use super::workspace::Lead;
use super::Core;

use context::{with_overlap, with_team};
use launch::{hand_task, own_checkout, reports_back, start, task_title, Opened};
use terminal::spawn_terminal;

#[cfg(test)]
use super::follow::TerminalAnswer;
#[cfg(test)]
use report::{is_calm, went_in};

const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_MODEL_CHARS: usize = 200;
const MAX_BRANCH_BYTES: usize = 200;
const MAX_REPO_BYTES: usize = 4096;
const MAX_SESSION_ID_CHARS: usize = 4_096;
const MAX_TITLE_CHARS: usize = 80;

const UNPROVED_SETUP: &str = " This project's setup is not proved on a fresh checkout, so checkouts may share ports and miss steps: load the project-setup skill and follow it.";
const REPORTS: &str = " When its turn fails, stops or asks something, or its land is sent back, you hear at once. A turn that finished calmly with its work landed, or a land that went in, comes as one line and wakes you promptly once that worker is idle (or rides on your next turn if you are busy). A turn that ends on something set to wake it sends nothing.";
const REPORTS_NON_GIT: &str = " When its turn fails, stops or asks something, you hear at once. A turn that finished calmly comes as one line and wakes you promptly once that worker is idle (or rides on your next turn if you are busy). A turn that ends on something set to wake it sends nothing.";

type SessionLocks = HashMap<(String, String), Arc<Mutex<()>>>;

#[derive(Default)]
pub(crate) struct Spawning {
    /// Serializes spawns so concurrent callers cannot both claim the last cap slot.
    one_at_a_time: Mutex<()>,
    /// Per-session lock serializing concurrent `resume` requests for the same closed session
    /// across `saved::open_now`, pruned worktree restoration, and registration.
    resuming: Mutex<SessionLocks>,
    /// Terminal agents being opened now, counted against caps before they run.
    opening: Mutex<HashSet<String>>,
    /// Session-file start offset of each terminal worker's last reported turn so redraws
    /// after a turn do not report twice.
    reported: Mutex<HashMap<String, u64>>,
}

impl Spawning {
    fn one_at_a_time(&self) -> std::sync::MutexGuard<'_, ()> {
        self.one_at_a_time.locked()
    }

    fn resume_lock(&self, cli: &str, session_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.resuming.locked();
        if map.len() >= 1024 {
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        map.entry((cli.to_owned(), session_id.to_owned()))
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn opening(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.opening.locked()
    }

    fn reported(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.reported.locked()
    }
}

fn open(core: &Core) -> HashSet<String> {
    let mut open = core.open_agents();
    open.extend(core.harness().spawning.opening().iter().cloned());
    open
}

pub(crate) fn lead_of(
    core: &Core,
    lead_id: &str,
    project: &str,
) -> Result<(Lead, PathBuf), String> {
    let run = core.workspaces().run_of(lead_id);
    if let Some(chat) = core.chats().get(lead_id) {
        let launch = chat.current_now();
        return Ok((
            Lead {
                provider: chat.provider().to_owned(),
                permission_mode: Some(launch.permission_mode),
                launcher: chat
                    .origin
                    .launcher
                    .clone()
                    .or_else(|| run.map(|run| run.launcher)),
                launch: Some(launch),
            },
            chat.launch.cwd.clone(),
        ));
    }
    let session = core
        .agent_session(lead_id)
        .ok_or("agent_spawn works only for an agent running in Sikemux")?;
    let info = session.info();
    let cwd = info.project.unwrap_or_else(|| project.to_owned());
    Ok((
        Lead {
            provider: info.agent_type.unwrap_or_default(),
            launch: None,
            launcher: run.as_ref().map(|run| run.launcher.clone()),
            permission_mode: run.map(|run| run.permission_mode),
        },
        PathBuf::from(cwd),
    ))
}

pub(crate) fn hire(core: &Core, worker: Worker<'_>) -> Result<AgentName, String> {
    let _one_at_a_time = core.harness().spawning.one_at_a_time();
    hire_held(core, worker)
}

fn hire_held(core: &Core, worker: Worker<'_>) -> Result<AgentName, String> {
    core.names().hire(worker, open(core))
}

pub(crate) fn held_work(core: &Core, agent_id: &str) -> Option<&'static str> {
    let agent = core.workspaces().agent(agent_id)?;
    let project = core
        .names()
        .get(agent_id)
        .map_or(agent.project.clone(), |named| named.project);
    if super::inbox::uncommitted(core, &project, agent_id, &agent.cwd) {
        return Some("has uncommitted changes");
    }
    agent
        .worktree
        .as_ref()
        .is_some_and(|worktree| !matches!(super::edits::unlanded(worktree), Ok(false)))
        .then_some("has unlanded commits")
}

const MAX_BATCH_TASKS: usize = 32;

pub(crate) async fn spawn(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    if request.params.get("tasks").is_some() {
        return spawn_batch(core, request).await;
    }
    let updating_ask = match text_param(&request.params, "ask", 128)? {
        Some(ask) => Some(super::questions::check_open_ask_for_update(core, ask)?),
        None => None,
    };
    let answer = spawn_inner(core, request, None).await?;
    if let Some(ask_id) = updating_ask {
        if let Some(agent_id) = answer.get("agentId").and_then(Value::as_str) {
            let mut updater = super::questions::asker_for_agent(core, agent_id);
            if let Some(name) = answer
                .get("name")
                .and_then(Value::as_str)
                .map(|name| name.trim().trim_start_matches('@'))
                .filter(|name| !name.is_empty())
            {
                updater.name = name.to_owned();
            }
            if let Some(cli) = answer
                .get("cli")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|cli| !cli.is_empty())
            {
                updater.cli = cli.to_owned();
            }
            let _ = super::questions::mark_updating(core, &ask_id, updater);
        }
    }
    Ok(answer)
}

fn auto_group_id(title: Option<&str>) -> String {
    let prefix = title
        .map(|raw| {
            let mut slug = String::new();
            let mut last_dash = false;
            for ch in raw.chars() {
                if ch.is_ascii_alphanumeric() {
                    slug.push(ch.to_ascii_lowercase());
                    last_dash = false;
                } else if !last_dash && !slug.is_empty() {
                    slug.push('-');
                    last_dash = true;
                }
                if slug.len() >= 24 {
                    break;
                }
            }
            slug.trim_end_matches('-').to_owned()
        })
        .filter(|slug| !slug.is_empty())
        .unwrap_or_else(|| "batch".to_owned());
    let suffix: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    format!("{prefix}-{suffix}")
}

struct PreparedBatch {
    children: Vec<(HarnessRequest, bool)>,
    group: Option<messages::group::GroupSpec>,
    auto_grouped: bool,
    reporting_count: usize,
    any_reports: bool,
}

fn prepare_batch_requests(request: &HarnessRequest) -> Result<PreparedBatch, String> {
    let params = &request.params;
    if text_param(params, "resume", MAX_SESSION_ID_CHARS)?.is_some() {
        return Err("tasks cannot be combined with resume".into());
    }
    if text_param(params, "mode", 32)? == Some("terminal") {
        return Err("tasks runs chat workers; leave mode out".into());
    }
    if text_param(params, "ask", 128)?.is_some() {
        return Err("tasks cannot be combined with ask".into());
    }
    let items = params
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or("tasks must be a non-empty array of worker specs")?;
    if items.is_empty() || items.len() > MAX_BATCH_TASKS {
        return Err(format!(
            "tasks must contain between 1 and {MAX_BATCH_TASKS} worker specs (got {})",
            items.len()
        ));
    }
    let shared_prompt = match params.get("prompt") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) if text.len() <= MAX_PROMPT_BYTES => Some(text.as_str()),
        Some(Value::String(text)) => {
            return Err(format!(
                "shared prompt is {} bytes; it holds at most {MAX_PROMPT_BYTES}",
                text.len()
            ));
        }
        Some(_) => return Err("prompt must be text".into()),
    };
    let batch_title = text_param(params, "title", MAX_TITLE_CHARS * 4)?;
    let explicit_group = messages::group::parse_group_spec(params)?;

    let shared_defaults = [
        "role",
        "cli",
        "model",
        "effort",
        "provider",
        "host",
        "checkout",
        "repo",
        "project",
        "readOnly",
        "report",
        "task",
        "work",
        "uncommitted",
    ];
    let item_override_keys = [
        "role",
        "cli",
        "model",
        "effort",
        "provider",
        "host",
        "checkout",
        "branch",
        "repo",
        "project",
        "readOnly",
        "report",
        "task",
        "work",
        "uncommitted",
    ];

    let mut parsed_items: Vec<(serde_json::Map<String, Value>, bool)> =
        Vec::with_capacity(items.len());
    let mut reporting_count = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!(
                "tasks[{idx}] must be an object with title and prompt"
            ));
        };
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| format!("tasks[{idx}].title must be nonempty text"))?;
        if title.len() > MAX_TITLE_CHARS * 4 {
            return Err(format!(
                "tasks[{idx}].title is too long (at most {} chars)",
                MAX_TITLE_CHARS
            ));
        }
        let item_prompt = obj
            .get("prompt")
            .and_then(Value::as_str)
            .filter(|p| !p.trim().is_empty())
            .ok_or_else(|| format!("tasks[{idx}].prompt must be nonempty text"))?;
        let combined_prompt = match shared_prompt {
            Some(shared) => format!("{shared}\n\n{item_prompt}"),
            None => item_prompt.to_owned(),
        };
        if combined_prompt.len() > MAX_PROMPT_BYTES {
            return Err(format!(
                "tasks[{idx}] combined prompt is {} bytes; it holds at most {MAX_PROMPT_BYTES}",
                combined_prompt.len()
            ));
        }
        let mut merged = serde_json::Map::new();
        if let Some(root) = params.as_object() {
            for key in shared_defaults {
                if let Some(value) = root.get(key) {
                    if !value.is_null() {
                        merged.insert(key.to_owned(), value.clone());
                    }
                }
            }
        }
        for key in item_override_keys {
            if let Some(value) = obj.get(key) {
                if !value.is_null() {
                    merged.insert(key.to_owned(), value.clone());
                }
            }
        }
        merged.insert("title".to_owned(), Value::String(title.to_owned()));
        merged.insert("prompt".to_owned(), Value::String(combined_prompt));
        let item_reports = match merged.get("report") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(format!("tasks[{idx}].report must be a boolean")),
        };
        if item_reports {
            reporting_count += 1;
        }
        parsed_items.push((merged, item_reports));
    }

    let (group_spec, auto_grouped) = if let Some(spec) = explicit_group {
        (Some(spec), false)
    } else if reporting_count >= 2 {
        let mut probe = serde_json::Map::new();
        let generated_id = auto_group_id(batch_title);
        probe.insert("group".to_owned(), Value::String(generated_id));
        if let Some(policy) = params.get("groupPolicy") {
            if !policy.is_null() {
                probe.insert("groupPolicy".to_owned(), policy.clone());
            }
        }
        if let Some(timeout) = params.get("groupTimeoutMs") {
            if !timeout.is_null() {
                probe.insert("groupTimeoutMs".to_owned(), timeout.clone());
            }
        }
        (
            messages::group::parse_group_spec(&Value::Object(probe))?,
            true,
        )
    } else {
        (None, false)
    };

    let children = parsed_items
        .into_iter()
        .map(|(mut merged, item_reports)| {
            if item_reports {
                if let Some(spec) = &group_spec {
                    merged.insert("group".to_owned(), Value::String(spec.id.clone()));
                    merged.insert(
                        "groupPolicy".to_owned(),
                        Value::String(spec.policy.as_str().to_owned()),
                    );
                    merged.insert("groupTimeoutMs".to_owned(), Value::from(spec.timeout_ms));
                }
            }
            let mut child = request.clone();
            child.params = Value::Object(merged);
            (child, item_reports)
        })
        .collect();

    Ok(PreparedBatch {
        children,
        group: group_spec,
        auto_grouped,
        reporting_count,
        any_reports: reporting_count > 0,
    })
}

async fn spawn_batch(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let prepared = prepare_batch_requests(request)?;
    super::swarm_safety::check_not_frozen(core)?;

    let mut batch_slots = match (&prepared.group, request.agent_id.as_deref()) {
        (Some(spec), Some(lead_id)) if prepared.reporting_count > 0 => {
            messages::group::reserve_batch(core, lead_id, spec, prepared.reporting_count)
                .into_iter()
        }
        _ => Vec::new().into_iter(),
    };

    let futs: Vec<_> = prepared
        .children
        .into_iter()
        .enumerate()
        .map(|(idx, (child, item_reports))| {
            let core = core.clone();
            let slot = item_reports.then(|| batch_slots.next()).flatten();
            async move {
                let title = child
                    .params
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let result = spawn_inner(&core, &child, slot).await;
                (idx, title, result)
            }
        })
        .collect();
    debug_assert!(batch_slots.next().is_none());
    let outcomes = futures_util::future::join_all(futs).await;

    let mut spawned = Vec::new();
    let mut failed = Vec::new();
    for (idx, title, result) in outcomes {
        match result {
            Ok(mut val) => {
                if let Some(fields) = val.as_object_mut() {
                    fields.insert("index".into(), idx.into());
                }
                spawned.push(val);
            }
            Err(error) => failed.push(json!({
                "index": idx,
                "title": title,
                "error": error,
            })),
        }
    }
    if spawned.is_empty() {
        let reasons = failed
            .iter()
            .map(|f| {
                format!(
                    "{}: {}",
                    f.get("title").and_then(Value::as_str).unwrap_or("task"),
                    f.get("error").and_then(Value::as_str).unwrap_or("failed")
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("Batch spawn failed for all tasks: {reasons}"));
    }

    let queued_count = spawned
        .iter()
        .filter(|entry| entry.get("queued").and_then(Value::as_bool) == Some(true))
        .count();
    let mut note = format!("Started {} worker(s)", spawned.len());
    if queued_count > 0 {
        note.push_str(&format!(
            " ({queued_count} queued to start automatically as slots open)"
        ));
    }
    if let Some(spec) = &prepared.group {
        note.push_str(&format!(
            " under completion barrier group \"{}\" ({}). You will wake once with a single consolidated summary.",
            spec.id,
            spec.policy.as_str()
        ));
    }
    if !failed.is_empty() {
        note.push_str(&format!(" {} task(s) failed to launch.", failed.len()));
    }

    let mut out = json!({
        "count": spawned.len(),
        "autoGrouped": prepared.auto_grouped,
        "spawned": spawned,
        "note": note,
    });
    if let Some(fields) = out.as_object_mut() {
        if let Some(spec) = &prepared.group {
            fields.insert("group".into(), spec.id.clone().into());
            fields.insert("groupPolicy".into(), spec.policy.as_str().into());
            fields.insert("groupTimeoutMs".into(), spec.timeout_ms.into());
        }
        if !failed.is_empty() {
            fields.insert("failed".into(), Value::Array(failed));
        }
        if prepared.any_reports {
            let next = if prepared.group.is_some() {
                "Their consolidated group summary wakes you once all siblings settle, so end your turn once your own work is done rather than waiting, polling, or calling agent_wait."
            } else {
                "Their answers wake you, so end your turn once your own work is done rather than waiting, polling or calling agent_wait."
            };
            fields.insert("next".into(), next.into());
        }
    }
    Ok(out)
}

async fn spawn_inner(
    core: &Arc<Core>,
    request: &HarnessRequest,
    mut batch_slot: Option<messages::group::PendingBatchSlot>,
) -> Result<Value, String> {
    let prompt = match request.params.get("prompt") {
        Some(Value::String(prompt)) if !prompt.trim().is_empty() && prompt.len() <= MAX_PROMPT_BYTES => {
            prompt.clone()
        }
        Some(Value::String(prompt)) if !prompt.trim().is_empty() => {
            return Err(format!(
                "prompt is {} bytes; it holds at most {MAX_PROMPT_BYTES}, so put long material in a file and name its path",
                prompt.len()
            ))
        }
        _ => return Err("prompt must be the new agent's task, as nonempty text".into()),
    };
    super::swarm_safety::check_not_frozen(core)?;
    if let Some(target_project) = text_param(&request.params, "project", MAX_REPO_BYTES)?
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        super::yolo_policy::refresh_if_expired_for_project_or_cwd(
            core,
            Some(target_project),
            Path::new(&request.project),
        )
        .await;
    }
    super::yolo_policy::refresh_if_expired_for_cwd_or_agent(
        core,
        Path::new(&request.project),
        request.agent_id.as_deref(),
    )
    .await;
    let parsed_group = messages::group::parse_group_spec(&request.params)?;
    let resume_early = text_param(&request.params, "resume", MAX_SESSION_ID_CHARS)?;
    let own = own_checkout(&request.params)?;
    let read_only = is_read_only_worker(&request.params, own);
    if resume_early.is_none() {
        if let Some(lead_id) = request.agent_id.as_deref() {
            check_spawn_depth(core, lead_id, read_only)?;
        }
    }
    let explicit_task = request.params.get("task").and_then(|value| {
        value.as_u64().or_else(|| {
            value
                .as_str()
                .map(|text| text.trim().trim_start_matches('#'))
                .and_then(|text| text.parse::<u64>().ok())
        })
    });
    if let Some(task_id) = explicit_task {
        let project = super::caller::project_of(core, request);
        if let Some((root_work_id, max_usd)) =
            super::board::verifier::work_budget_target(core, &project, task_id)
        {
            if let Some(max_usd) = max_usd {
                super::swarm_safety::set_work_budget_max_usd(
                    core,
                    &project,
                    root_work_id,
                    Some(max_usd),
                );
            }
            super::swarm_safety::check_work_budget(core, &project, root_work_id)?;
        }
    } else if let Some(lead_id) = request.agent_id.as_deref() {
        super::swarm_safety::check_agent_work_budget(core, lead_id)?;
    }
    let mut placed_local: Option<(Option<String>, super::hosts::place::PendingGuard)> = None;
    let explicit_host = text_param(&request.params, "host", 200)?;
    let requested_repo = text_param(&request.params, "repo", MAX_REPO_BYTES)?.map(str::to_owned);
    let has_connected_peer = super::hosts::place::has_connected_peer(core);
    let has_shed_only_project = core.workspaces().projects().iter().any(|project| {
        project
            .org_project
            .as_ref()
            .and_then(|link| link.execution_policy)
            == Some(sikemux_view::org_catalog::ProjectExecutionPolicy::ShedOnly)
    });
    let auto_eligible = explicit_host.is_none()
        && text_param(&request.params, "resume", MAX_SESSION_ID_CHARS)?.is_none()
        && text_param(&request.params, "mode", 32)? != Some("terminal")
        && text_param(&request.params, "provider", 64)?.is_none()
        && text_param(&request.params, "project", MAX_REPO_BYTES)?.is_none()
        && (has_connected_peer || has_shed_only_project);
    let auto_omitted = auto_eligible && requested_repo.is_none();
    if let Some(host) = explicit_host.or(auto_eligible.then_some("auto")) {
        if explicit_host.is_some()
            && text_param(&request.params, "resume", MAX_SESSION_ID_CHARS)?.is_some()
        {
            return elsewhere::spawn(core, request, host, prompt, batch_slot).await;
        }
        let lead_id = request
            .agent_id
            .clone()
            .ok_or("agent_spawn needs the calling agent's id")?;
        struct PlacementLookup {
            plan: super::role_routing::PlacementPlan,
            cwd: PathBuf,
            should_place: bool,
            project_identity: Option<String>,
            repo_identity: Option<String>,
            repo_alias: Option<String>,
            target_repo_uncloned: bool,
            target_repo_has_remote_url: bool,
            execution_policy: Option<sikemux_view::org_catalog::ProjectExecutionPolicy>,
            org_id: Option<String>,
        }
        let lookup = {
            let (core, request, lead_id) = (core.clone(), request.clone(), lead_id.clone());
            let cli_param = text_param(&request.params, "cli", 64)?.map(|cli| cli.to_lowercase());
            let model_param = text_param(&request.params, "model", 128)?.map(str::to_owned);
            let effort_param = text_param(&request.params, "effort", 64)?.map(str::to_owned);
            let role_param = text_param(&request.params, "role", 64)?.map(str::to_owned);
            let requested_repo_clone = requested_repo.clone();
            let explicit_host_set = explicit_host.is_some();
            blocking(move || {
                let (lead, cwd) = lead_of(&core, &lead_id, &request.project)?;
                let project = super::caller::project_of(&core, &request);
                let plan = match role_param {
                    Some(role) => super::role_routing::candidates_for_placement(
                        &core,
                        super::role_routing::RoleRequest {
                            project: &project,
                            cwd: &cwd,
                            role: &role,
                            lead_cli: lead.cli(),
                            explicit_cli: cli_param.as_deref(),
                            explicit_model: model_param.as_deref(),
                            explicit_effort: effort_param.as_deref(),
                            explicit_provider: None,
                        },
                    )?,
                    None => super::role_routing::default_placement_plan(
                        &core,
                        &project,
                        lead.cli(),
                        cli_param.as_deref(),
                        model_param.as_deref(),
                        effort_param.as_deref(),
                    )?,
                };
                let owning_project = super::hosts::code::project_for_cwd(&core, &cwd);
                let execution_policy = owning_project
                    .as_ref()
                    .and_then(|proj| proj.org_project.as_ref())
                    .and_then(|link| link.execution_policy);
                let org_id = owning_project
                    .as_ref()
                    .and_then(|proj| proj.org_project.as_ref())
                    .map(|link| link.org_id.clone());
                let project_identity = owning_project
                    .as_ref()
                    .and_then(|proj| proj.identity.clone());
                // Check target AttachedRepo checkout presence directly (not `!is_git_repo(&cwd)`),
                // so mixed multi-repo projects (some cloned locally, some uncloned) still route
                // uncloned targets to warm peers or Org Sheds while leaving 0-repo projects intact.
                let uncloned_repo = owning_project.as_ref().and_then(|proj| {
                    super::hosts::code::resolve_uncloned_target_repo(
                        proj,
                        &cwd,
                        requested_repo_clone.as_deref(),
                    )
                });
                let target_repo_uncloned = uncloned_repo.is_some();
                let target_repo_has_remote_url = uncloned_repo.is_some_and(|repo| {
                    repo.remote_url
                        .as_deref()
                        .is_some_and(|url| !url.trim().is_empty())
                });
                let (repo_identity, repo_alias) = if let Some(attached) = uncloned_repo {
                    (
                        super::hosts::code::attached_repo_identity(attached),
                        Some(attached.name.clone()),
                    )
                } else if let (Some(proj), Some(req)) =
                    (owning_project.as_ref(), requested_repo_clone.as_deref())
                {
                    proj.resolve_repo(req)
                        .ok()
                        .map_or((None, None), |attached| {
                            (
                                super::hosts::code::attached_repo_identity(attached),
                                Some(attached.name.clone()),
                            )
                        })
                } else {
                    (None, None)
                };
                let should_place = should_auto_place(
                    explicit_host_set,
                    execution_policy,
                    has_connected_peer,
                    target_repo_uncloned,
                    requested_repo_clone.is_some(),
                    &cwd,
                );
                Ok(PlacementLookup {
                    plan,
                    cwd,
                    should_place,
                    project_identity,
                    repo_identity,
                    repo_alias,
                    target_repo_uncloned,
                    target_repo_has_remote_url,
                    execution_policy,
                    org_id,
                })
            })
            .await
            .map_err(|error| error.to_string())?
        };
        if lookup.should_place {
            let strict_placement = explicit_host.is_some()
                || lookup.execution_policy
                    == Some(sikemux_view::org_catalog::ProjectExecutionPolicy::ShedOnly)
                || lookup.target_repo_uncloned;
            let title = text_param(&request.params, "title", MAX_TITLE_CHARS * 4)?;
            let resolved = {
                let (core, host, prompt, lead_id) = (
                    core.clone(),
                    host.to_owned(),
                    prompt.clone(),
                    lead_id.clone(),
                );
                let title = title.map(str::to_owned);
                let mode = if explicit_host.is_none() {
                    super::hosts::place::AutoMode::Omitted
                } else {
                    super::hosts::place::AutoMode::Explicit
                };
                blocking(move || {
                    Ok(super::hosts::place::resolve(
                        &core,
                        super::hosts::place::PlaceRequest {
                            host: &host,
                            mode,
                            plan: &lookup.plan,
                            caller_id: Some(&lead_id),
                            cwd: &lookup.cwd,
                            prompt: &prompt,
                            title: title.as_deref(),
                            project_identity: lookup.project_identity.as_deref(),
                            repo_identity: lookup.repo_identity.as_deref(),
                            repo_alias: lookup.repo_alias.as_deref(),
                            target_repo_uncloned: lookup.target_repo_uncloned,
                            target_repo_has_remote_url: lookup.target_repo_has_remote_url,
                            execution_policy: lookup.execution_policy,
                            org_id: lookup.org_id.as_deref(),
                            read_only,
                        },
                    ))
                })
                .await
                .map_err(|error| error.to_string())?
            };
            match resolved {
                Ok(super::hosts::place::Target::ExplicitRemote { link, _guard }) => {
                    return elsewhere::spawn_on(
                        core, request, link, prompt, None, None, batch_slot,
                    )
                    .await;
                }
                Ok(super::hosts::place::Target::PlacedRemote {
                    link,
                    placed_because,
                    chosen,
                    _guard,
                }) => {
                    return elsewhere::spawn_on(
                        core,
                        request,
                        link,
                        prompt,
                        Some(placed_because),
                        Some(*chosen),
                        batch_slot,
                    )
                    .await;
                }
                Ok(super::hosts::place::Target::PlacedLocal {
                    placed_because,
                    _guard,
                }) => {
                    placed_local = Some(((!auto_omitted).then_some(placed_because), _guard));
                }
                Err(super::hosts::place::PlaceError::NeedsSignIn(needed)) => {
                    if strict_placement {
                        if super::sign_in_asks::resolve_harness(&needed.cli).is_some() {
                            let why = if needed.auth_expired {
                                format!(
                                    "Sign back in to {} on {} to run a worker there",
                                    needed.cli, needed.link.name
                                )
                            } else {
                                format!(
                                    "Set up or sign in to {} on {} to run a worker there",
                                    needed.cli, needed.link.name
                                )
                            };
                            let missing_hint = needed.auth_expired.then_some(false);
                            return super::sign_in_asks::emit_harness_card(
                                core,
                                &lead_id,
                                &needed.cli,
                                Some(&needed.link),
                                missing_hint,
                                needed.auth_expired,
                                &why,
                            )
                            .await;
                        }
                        return Err(needed.detail);
                    }
                }
                Err(super::hosts::place::PlaceError::Other(error)) => {
                    if strict_placement {
                        return Err(error);
                    }
                }
            }
        }
    }
    let resume = text_param(&request.params, "resume", MAX_SESSION_ID_CHARS)?.map(str::to_owned);
    match request.params.get("mode") {
        None | Some(Value::Null) => {}
        Some(Value::String(mode)) if mode == "chat" => {}
        Some(Value::String(mode)) if mode == "terminal" && resume.is_none() => {
            let lead_name = request
                .agent_id
                .as_deref()
                .map(|id| super::names::at_name(&core.names().name_or_id(id)));
            let title = task_title(&request.params)?;
            let cli = text_param(&request.params, "cli", 64)?.map(str::to_owned);
            let _governor_permit = super::swarm_safety::admit_spawn(
                core,
                super::swarm_safety::SpawnTicketRequest {
                    agent_id: None,
                    lead_id: request.agent_id.clone(),
                    lead_name,
                    project: super::caller::project_of(core, request),
                    title,
                    cli,
                    read_only: false,
                },
            )
            .await?;
            return spawn_terminal(core, request, prompt, batch_slot).await;
        }
        Some(Value::String(mode)) if mode == "terminal" => {
            return Err("resume reopens the session as a chat; leave mode out".into())
        }
        Some(_) => return Err("mode must be chat or terminal".into()),
    }
    if let (Some(wanted), Some(lead)) = (&resume, &request.agent_id) {
        if super::hosts::reopen::closed_elsewhere(core, lead, wanted).is_some() {
            return super::hosts::reopen::reopen(core, request, None, wanted, prompt).await;
        }
    }
    let saved = match resume {
        Some(session_id) => {
            let (owner, cli) = (core.clone(), request.params.get("cli").cloned());
            let saved = blocking(move || {
                let cli = cli.as_ref().and_then(Value::as_str).map(str::to_lowercase);
                saved::locate(&owner, session_id.trim(), cli.as_deref()).map_err(Into::into)
            })
            .await
            .map_err(|error| error.to_string())?;
            if let Some((agent_id, name)) = &saved.open {
                return send_to_open(core, request, &saved, agent_id, name.as_deref(), prompt)
                    .await;
            }
            Some(saved)
        }
        None => None,
    };
    if let (Some(saved), Some(caller)) = (&saved, &request.agent_id) {
        let returning =
            (core.names()).returning_id(Some(&saved.cli), &saved.session_id, open(core));
        if core.names().leads(&returning, caller) {
            return reopen_own_lead(core, request, saved, returning, prompt).await;
        }
    }
    let role_param = text_param(&request.params, "role", 64)?.map(str::to_owned);
    if saved.is_some() && role_param.is_some() {
        return Err("resume reopens an existing session; leave role out".into());
    }
    let explicit_cli = text_param(&request.params, "cli", 64)?.map(|cli| cli.trim().to_lowercase());
    let explicit_model =
        text_param(&request.params, "model", MAX_MODEL_CHARS)?.map(|model| model.trim().to_owned());
    let explicit_effort =
        text_param(&request.params, "effort", 32)?.map(|effort| effort.trim().to_owned());
    let explicit_provider =
        text_param(&request.params, "provider", 64)?.map(|id| id.trim().to_owned());
    let admission = {
        let lead_name = request
            .agent_id
            .as_deref()
            .map(|id| super::names::at_name(&core.names().name_or_id(id)));
        let title = task_title(&request.params)?;
        super::swarm_safety::admit_or_queue(
            core,
            super::swarm_safety::SpawnTicketRequest {
                agent_id: None,
                lead_id: request.agent_id.clone(),
                lead_name,
                project: super::caller::project_of(core, request),
                title,
                cli: explicit_cli.clone(),
                read_only,
            },
        )?
    };
    let _governor_permit = match admission {
        super::swarm_safety::AdmitOrQueue::Admitted(permit) => permit,
        super::swarm_safety::AdmitOrQueue::Queued(ticket) => {
            if saved.is_none() {
                if let Some(lead_id) = request.agent_id.clone() {
                    let reports = reports_back(&request.params)?;
                    let title = task_title(&request.params)?;
                    let provider_hint = explicit_cli
                        .clone()
                        .or_else(|| {
                            core.chats()
                                .get(&lead_id)
                                .map(|chat| chat.provider().to_owned())
                        })
                        .unwrap_or_default();
                    let hired = hire_here(core, &lead_id, &provider_hint, reports, &title)?;
                    super::swarm_safety::bind_queued_agent(core, &ticket.id, &hired.agent_id);
                    if reports {
                        if let Some(spec) = &parsed_group {
                            messages::group::register_member_with_slot(
                                core,
                                &lead_id,
                                &hired.agent_id,
                                &hired.name,
                                spec,
                                batch_slot.take(),
                            );
                        }
                    }
                    let shown = super::names::at_name(&hired.name);
                    let queue_id = ticket.id.clone();
                    let queue_position = ticket.position;
                    let queue_reason = ticket.reason.clone();
                    let agent_id_out = hired.agent_id.clone();
                    let mut answer = json!({
                        "name": shown,
                        "agentId": agent_id_out,
                        "queued": true,
                        "queueId": queue_id,
                        "queuePosition": queue_position,
                        "reportsBack": reports,
                        "note": format!(
                            "{shown} is queued (position {queue_position}: {queue_reason}) and will start automatically as soon as a worker slot opens."
                        ),
                    });
                    if let Some(fields) = answer.as_object_mut() {
                        if let Some(role) = &role_param {
                            fields.insert("role".into(), role.clone().into());
                        }
                        if let Some(spec) = &parsed_group {
                            if reports {
                                fields.insert("group".into(), spec.id.clone().into());
                                fields.insert("groupPolicy".into(), spec.policy.as_str().into());
                                fields.insert("groupTimeoutMs".into(), spec.timeout_ms.into());
                            }
                        }
                        if let Some((Some(reason), _)) = &placed_local {
                            fields.insert("host".into(), "this".into());
                            fields.insert("placedBecause".into(), reason.clone().into());
                        }
                    }
                    let core_bg = core.clone();
                    let request_bg = request.clone();
                    let prompt_bg = prompt.clone();
                    let role_bg = role_param.clone();
                    let cli_bg = explicit_cli.clone();
                    let model_bg = explicit_model.clone();
                    let effort_bg = explicit_effort.clone();
                    let provider_bg = explicit_provider.clone();
                    let lead_bg = lead_id.clone();
                    let hired_bg = hired.clone();
                    let grouped = parsed_group.is_some() && reports;
                    tokio::spawn(async move {
                        let permit = match ticket.wait().await {
                            Ok(permit) => permit,
                            Err(reason) => {
                                elsewhere::never_started(&core_bg, &hired_bg);
                                if grouped {
                                    let _ = messages::group::fail_member(
                                        &core_bg,
                                        &hired_bg.agent_id,
                                        reason.clone(),
                                        Some(reason),
                                    )
                                    .await;
                                }
                                return;
                            }
                        };
                        let outcome = start_local_after_permit(
                            &core_bg,
                            &request_bg,
                            prompt_bg,
                            None,
                            role_bg,
                            cli_bg,
                            model_bg,
                            effort_bg,
                            provider_bg,
                            read_only,
                            Some(hired_bg.clone()),
                            None,
                            None,
                        )
                        .await;
                        drop(permit);
                        if let Err(err) = outcome {
                            elsewhere::never_started(&core_bg, &hired_bg);
                            if grouped {
                                let _ = messages::group::fail_member(
                                    &core_bg,
                                    &hired_bg.agent_id,
                                    err.clone(),
                                    Some(err),
                                )
                                .await;
                            } else {
                                let _ = messages::from_hosts(
                                    &core_bg,
                                    lead_bg,
                                    format!(
                                        "Queued worker {} failed to start: {err}",
                                        super::names::at_name(&hired_bg.name)
                                    ),
                                )
                                .await;
                            }
                        }
                    });
                    return Ok(woken_by_answers(answer, reports));
                }
            }
            ticket.wait().await?
        }
    };
    let placed_reason = placed_local.as_ref().and_then(|(reason, _)| reason.clone());
    match start_local_after_permit(
        core,
        request,
        prompt,
        saved,
        role_param,
        explicit_cli,
        explicit_model,
        explicit_effort,
        explicit_provider,
        read_only,
        None,
        placed_reason,
        batch_slot,
    )
    .await?
    {
        LocalStartOutcome::Ready(answer) => Ok(answer),
        LocalStartOutcome::AlreadyOpen {
            saved,
            agent_id,
            name,
            prompt,
        } => send_to_open(core, request, &saved, &agent_id, name.as_deref(), prompt).await,
    }
}

enum LocalStartOutcome {
    Ready(Value),
    AlreadyOpen {
        saved: Saved,
        agent_id: String,
        name: Option<String>,
        prompt: String,
    },
}

#[allow(clippy::too_many_arguments)]
async fn start_local_after_permit(
    core: &Arc<Core>,
    request: &HarnessRequest,
    prompt: String,
    saved: Option<Saved>,
    role_param: Option<String>,
    explicit_cli: Option<String>,
    explicit_model: Option<String>,
    explicit_effort: Option<String>,
    explicit_provider: Option<String>,
    read_only: bool,
    pre_hired: Option<Hired>,
    placed_reason: Option<String>,
    batch_slot: Option<messages::group::PendingBatchSlot>,
) -> Result<LocalStartOutcome, String> {
    if saved.is_none() {
        let book = core.workspaces().accounts().unwrap_or_default();
        if let (Some(role), None) = (&role_param, &explicit_cli) {
            let project = super::caller::project_of(core, request);
            let lead_cli = request
                .agent_id
                .as_deref()
                .and_then(|lead| core.chats().get(lead))
                .map(|chat| chat.provider().to_owned());
            let clis =
                super::role_routing::chain_clis_for(core, &project, role, lead_cli.as_deref());
            let freshens: Vec<_> = clis
                .into_iter()
                .filter(|cli| book.smart_for(cli))
                .map(|cli| super::agent_accounts::freshen(core.clone(), book.clone(), cli))
                .collect();
            futures_util::future::join_all(freshens).await;
        }
    }
    let resolved_role = match (&saved, &role_param, &request.agent_id) {
        (None, Some(role), Some(lead_id)) => {
            let (core, request, role, lead_id) =
                (core.clone(), request.clone(), role.clone(), lead_id.clone());
            let (explicit_cli, explicit_model, explicit_effort, explicit_provider) = (
                explicit_cli.clone(),
                explicit_model.clone(),
                explicit_effort.clone(),
                explicit_provider.clone(),
            );
            let resolved = blocking(move || {
                let (lead, lead_cwd) = lead_of(&core, &lead_id, &request.project)?;
                let (cwd, project) = target_project_cwd(&core, &lead_id, &request, lead_cwd)?;
                super::role_routing::resolve(
                    &core,
                    super::role_routing::RoleRequest {
                        project: &project,
                        cwd: &cwd,
                        role: &role,
                        lead_cli: lead.cli(),
                        explicit_cli: explicit_cli.as_deref(),
                        explicit_model: explicit_model.as_deref(),
                        explicit_effort: explicit_effort.as_deref(),
                        explicit_provider: explicit_provider.as_deref(),
                    },
                )
                .map_err(Into::into)
            })
            .await
            .map_err(|error| error.to_string())?;
            Some(resolved)
        }
        _ => None,
    };
    let group_registered = pre_hired.is_some();
    let (hired, freshen_provider) = match (&saved, &request.agent_id, pre_hired) {
        (None, Some(lead), Some(existing)) => {
            let provider = explicit_cli
                .clone()
                .or_else(|| resolved_role.as_ref().map(|role| role.cli.clone()))
                .or_else(|| {
                    core.chats()
                        .get(lead)
                        .map(|chat| chat.provider().to_owned())
                })
                .unwrap_or_default();
            let needs_freshen =
                (resolved_role.is_none() || explicit_cli.is_some()).then_some(provider);
            (Some(existing), needs_freshen)
        }
        (None, Some(lead), None) => {
            let provider = explicit_cli
                .clone()
                .or_else(|| resolved_role.as_ref().map(|role| role.cli.clone()))
                .or_else(|| {
                    core.chats()
                        .get(lead)
                        .map(|chat| chat.provider().to_owned())
                })
                .unwrap_or_default();
            let reports = reports_back(&request.params)?;
            let hired = match elsewhere::hire_elsewhere(core, lead, &provider, reports).await? {
                Some(hired) => Some(hired),
                None => Some(hire_here(
                    core,
                    lead,
                    &provider,
                    reports,
                    &task_title(&request.params)?,
                )?),
            };
            let needs_freshen =
                (resolved_role.is_none() || explicit_cli.is_some()).then_some(provider);
            (hired, needs_freshen)
        }
        _ => (None, None),
    };
    if let Some(provider) = freshen_provider.filter(|provider| !provider.is_empty()) {
        let book = core.workspaces().accounts().unwrap_or_default();
        if book.smart_for(&provider) {
            super::agent_accounts::freshen(core.clone(), book, provider).await;
        }
    }
    if let Some(lead) = &request.agent_id {
        rename_in(core, lead);
    }
    let opened = {
        let (owner, request, resumed) = (core.clone(), request.clone(), saved.clone());
        let named = hired.clone();
        blocking(move || {
            start(
                &owner,
                &request,
                resumed.as_ref(),
                named.as_ref(),
                resolved_role.as_ref(),
                group_registered,
                batch_slot,
            )
            .map_err(Into::into)
        })
        .await
        .map_err(|error| {
            if let Some(hired) = &hired {
                elsewhere::never_started(core, hired);
            }
            if error
                .to_string()
                .ends_with(sikemux_agents::agent_accounts::status::NEEDS_SIGN_IN)
            {
                let core = core.clone();
                tokio::spawn(async move {
                    super::agent_accounts::check_launchers(&core).await;
                    super::workspace::refresh_launchers(core).await;
                });
            }
            error.to_string()
        })?
    };
    if let Some(lead) = &request.agent_id {
        rename_in(core, lead);
    }
    #[expect(
        clippy::unreachable,
        reason = "start answers AlreadyOpen only for a session it was asked to resume"
    )]
    let started = match (opened, saved) {
        (Opened::New(started), saved) => (*started, saved),
        (Opened::AlreadyOpen(agent_id, name), Some(saved)) => {
            return Ok(LocalStartOutcome::AlreadyOpen {
                saved,
                agent_id,
                name,
                prompt,
            });
        }
        (Opened::AlreadyOpen(..), None) => unreachable!("only a resumed session is already open"),
    };
    let (started, saved) = started;
    if read_only {
        super::swarm_safety::mark_read_only(core, &started.agent_id);
    }
    let reports = started.reports;
    let shown = super::names::at_name(&started.name);
    let starting = match &saved {
        Some(saved) => format!("{shown} is reopening \"{}\" in its own tab", saved.title),
        None => format!("{shown} is starting in its own tab"),
    };
    let (unproved, has_git) = {
        let owner = core.clone();
        let project_path = request.project.clone();
        let has_checkout = started.checkout.is_some();
        blocking(move || {
            let unproved = has_checkout && {
                let project = owner.workspaces().project_of(Path::new(&project_path));
                !super::setup_check::proved(&owner, &project)
            };
            let has_git = super::launching::project_has_git(&owner, Path::new(&project_path));
            Ok((unproved, has_git))
        })
        .await
        .unwrap_or((false, false))
    };
    let reports_note = if !reports {
        ""
    } else if has_git {
        REPORTS
    } else {
        REPORTS_NON_GIT
    };
    let answer = json!({
        "name": shown,
        "agentId": started.agent_id,
        "cli": started.provider,
        "model": started.model,
        "provider": started.paid_by,
        "resumed": saved.as_ref().map(|saved| &saved.session_id),
        "reportsBack": reports,
        "note": format!(
            "{starting} and gets your prompt once it is ready.{reports_note}{}",
            if unproved { UNPROVED_SETUP } else { "" },
        ),
    });
    let spawn_title = request
        .params
        .get("title")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .or_else(|| saved.as_ref().map(|s| s.title.as_str()))
        .unwrap_or("");
    let (answer, dynamic_tail) = with_related_context(
        core,
        &request.project,
        &started.agent_id,
        spawn_title,
        &prompt,
        answer,
    )
    .await;
    let mut answer = match (&saved, &request.agent_id) {
        (None, Some(lead)) => {
            let answer = if read_only {
                answer
            } else {
                with_overlap(core, lead, &started.agent_id, &prompt, answer).await
            };
            with_team(core, lead, &started.agent_id, answer)
        }
        _ => answer,
    };
    if let Some(fields) = answer.as_object_mut() {
        if let Some(role) = &started.role {
            fields.insert("role".into(), role.clone().into());
        }
        if let Some(reason) = &started.routed_because {
            fields.insert("routedBecause".into(), reason.clone().into());
        }
        if let Some(from) = &started.failover_from {
            fields.insert("failoverFrom".into(), from.clone().into());
        }
        if let Some(spec) = &started.group {
            fields.insert("group".into(), spec.id.clone().into());
            fields.insert("groupPolicy".into(), spec.policy.as_str().into());
            fields.insert("groupTimeoutMs".into(), spec.timeout_ms.into());
        }
        if let Some(reason) = placed_reason {
            fields.insert("host".into(), "this".into());
            fields.insert("placedBecause".into(), reason.into());
        }
    }
    let core = core.clone();
    tokio::spawn(async move { hand_task(&core, started, prompt, dynamic_tail).await });
    Ok(LocalStartOutcome::Ready(woken_by_answers(answer, reports)))
}

/// Reserves the worker's name before slow setup so it appears on the lead's row immediately.
fn hire_here(
    core: &Core,
    lead: &str,
    provider: &str,
    reports: bool,
    task: &str,
) -> Result<Hired, String> {
    let agent_id = crate::server::names::new_agent_id();
    let named = hire_held(
        core,
        Worker {
            agent_id: &agent_id,
            lead,
            project: None,
            provider,
            session: None,
            reports,
            task: Some(task),
        },
    )?;
    Ok(Hired {
        host: None,
        agent_id,
        name: named.name,
    })
}

pub(crate) fn rename_in(core: &Core, lead: &str) {
    if let Some(chat) = core.chats().get(lead) {
        chat.feed.rename_agents();
    }
}

async fn send_to_open(
    core: &Arc<Core>,
    request: &HarnessRequest,
    saved: &Saved,
    agent_id: &str,
    name: Option<&str>,
    prompt: String,
) -> Result<Value, String> {
    let shown = name
        .map(super::names::at_name)
        .unwrap_or_else(|| agent_id.to_owned());
    let stopped = {
        let (core, agent_id) = (core.clone(), agent_id.to_owned());
        blocking(move || {
            Ok(crate::server::roster::listed(&core).iter().any(|agent| {
                agent.agent_id == agent_id && agent.reach == crate::server::roster::Reach::Stopped
            }))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    if stopped {
        launching::wake(core, agent_id.to_owned())
            .await
            .map_err(|error| {
                format!(
                    "{shown} has \"{}\" open but did not start again: {error}",
                    saved.title
                )
            })?;
    }
    let mut message = request.clone();
    message.params = json!({ "to": agent_id, "text": prompt });
    let sent = messages::send(core, &message).await?;
    let title = &saved.title;
    let opened = match stopped {
        true => {
            format!("had \"{title}\" open and had stopped, so Sikemux started it again there and")
        }
        false => format!("already has \"{title}\" open, so"),
    };
    Ok(json!({
        "name": shown,
        "agentId": agent_id,
        "cli": saved.cli,
        "alreadyOpen": true,
        "sent": sent,
        "note": format!("{shown} {opened} your prompt went to it as a message, as agent_send sends one."),
    }))
}

/// Reopens a closed ancestor under its own lead rather than as the caller's worker.
async fn reopen_own_lead(
    core: &Arc<Core>,
    request: &HarnessRequest,
    saved: &Saved,
    agent_id: String,
    prompt: String,
) -> Result<Value, String> {
    let title = &saved.title;
    let taken = launching::reopen_agent(core, agent_id)
        .await
        .map_err(|error| format!("reopening \"{title}\" failed: {error}"))?;
    let agent_id = taken.agent_id;
    let name = core.names().name_or_id(&agent_id);
    let shown = super::names::at_name_now(core, &agent_id);
    let mut message = request.clone();
    message.params = json!({ "to": agent_id, "text": prompt });
    let sent = messages::send(core, &message).await?;
    Ok(json!({
        "name": shown,
        "agentId": agent_id,
        "cli": saved.cli,
        "resumed": saved.session_id,
        "reportsBack": false,
        "sent": sent,
        "note": format!("{} leads you, so Sikemux reopened \"{title}\" as that agent itself, not as your worker, and your prompt went to it as a message, as agent_send sends one. It does not report back to you: a reply comes as a message only if it sends one.", messages::called(&name, &agent_id)),
    }))
}

fn woken_by_answers(mut answer: Value, reports: bool) -> Value {
    if reports {
        if let Some(object) = answer.as_object_mut() {
            object.insert("next".to_owned(), "Its answer wakes you, so end your turn once your own work is done rather than waiting, polling or calling agent_wait.".into());
        }
    }
    answer
}

fn should_auto_place(
    explicit_host_set: bool,
    execution_policy: Option<sikemux_view::org_catalog::ProjectExecutionPolicy>,
    has_connected_peer: bool,
    target_repo_uncloned: bool,
    requested_repo_set: bool,
    cwd: &Path,
) -> bool {
    let is_shed_only =
        execution_policy == Some(sikemux_view::org_catalog::ProjectExecutionPolicy::ShedOnly);
    let is_shed_preferred =
        execution_policy == Some(sikemux_view::org_catalog::ProjectExecutionPolicy::ShedPreferred);
    if explicit_host_set || is_shed_only {
        true
    } else if target_repo_uncloned || is_shed_preferred {
        has_connected_peer
    } else if requested_repo_set {
        false
    } else {
        // Allow both git and zero-repo Work OS workspaces to auto-place on connected peers
        // instead of requiring a local git HEAD.
        has_connected_peer && cwd.is_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::turn::WorkAt;

    /// @Jinichi's final answer after a terraform apply failed on all 24 resources, which reached
    /// its lead only as a line in the person's next message.
    const FAILED_APPLY: &str = "I didn't apply PR #88. The dev apply failed before it changed \
        anything, and I didn't touch production.\n\n\
        **Fix:** remove the parentheses. It needs a small terraform PR (Jordan wrote #88).\n\n\
        **Decision for you:** should I open the one-line fix PR and, once it's merged, redo the \
        dev targeted plan and apply? Or does it go back to Jordan? The plan files and logs are \
        next to the worktree, in `~/proj/acme/worktrees/`.";

    #[test]
    fn a_turn_that_changed_nothing_reaches_its_lead_at_once() {
        let answer = TerminalAnswer::Said(FAILED_APPLY.to_owned());
        let settled = went_in(Some(WorkAt::None));
        assert!(!is_calm(
            &Ending::Finished,
            Some(&answer),
            settled,
            true,
            false
        ));
    }

    #[test]
    fn own_checkout_branch_uses_title_before_prompt() {
        assert_eq!(
            checkout_branch(
                None,
                Some("Build Project right-click menu"),
                "Kishore just approved Option 2. Implement the right-click menu.",
            ),
            "feat/project-right-click-menu"
        );
        assert_eq!(
            checkout_branch(
                None,
                Some("   "),
                "Fix host pill border contrast in the left rail.",
            ),
            "fix/host-pill-border-contrast-left"
        );
        assert_eq!(
            checkout_branch(
                Some("fix/custom-name"),
                Some("Build Project right-click menu"),
                "Kishore just approved Option 2.",
            ),
            "fix/custom-name"
        );
    }

    fn init_git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).expect("create repo dir");
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            crate::git::Git::at(dir).text(&args).expect("git init");
        }
    }

    fn sample_project(
        path: PathBuf,
        repos: Vec<sikemux_view::workspace::AttachedRepo>,
    ) -> sikemux_view::workspace::ProjectInfo {
        let mut info: sikemux_view::workspace::ProjectInfo = serde_json::from_value(json!({
            "id": "proj-test",
            "name": "Test Project",
            "path": path,
            "identity": "ws:test",
        }))
        .expect("sample project");
        info.repos = repos;
        info
    }

    fn sample_repo(
        id: &str,
        name: &str,
        path: PathBuf,
        primary: bool,
    ) -> sikemux_view::workspace::AttachedRepo {
        sikemux_view::workspace::AttachedRepo {
            id: id.into(),
            name: name.into(),
            path: Some(path),
            primary,
            identity: None,
            git: None,
            code_host: None,
            org_repo_id: None,
            remote_url: None,
            repo_slug: None,
            provider: None,
            default_branch: None,
            suggested_local_path: None,
            existing_project: None,
        }
    }

    #[test]
    fn resolve_spawn_repo_handles_zero_one_and_multi_repo_projects() {
        let dir = tempfile::tempdir().unwrap();
        let legal = dir.path().join("legal-ops");
        std::fs::create_dir_all(&legal).unwrap();
        std::fs::write(legal.join("policy.md"), "# Policy\n").unwrap();

        let api = dir.path().join("api-repo");
        let web = dir.path().join("web-repo");
        init_git_repo(&api);
        init_git_repo(&web);

        // 0-repo project: shared and own checkouts both work cleanly without git errors.
        let zero = sample_project(legal.clone(), Vec::new());
        assert_eq!(
            launch::resolve_spawn_repo(Some(&zero), &legal, None, false).unwrap(),
            legal
        );
        let target = launch::resolve_spawn_repo(Some(&zero), &legal, None, true).unwrap();
        assert_eq!(target, legal);
        let (snap_tree, snap_cwd) = crate::server::worktree::agent::cut_or_snapshot_with(
            &target,
            &legal,
            "feat/policy-update",
            false,
        )
        .expect("0-repo own checkout should create folder snapshot cleanly");
        assert!(snap_tree.branch.starts_with("snapshot/"));
        assert!(snap_cwd.join("policy.md").is_file());
        crate::server::worktree::remove(&snap_tree.repo, &snap_tree.path, &snap_tree.branch);

        let err = launch::resolve_spawn_repo(Some(&zero), &legal, Some("api"), false).unwrap_err();
        assert!(
            err.contains("has no attached repositories"),
            "unexpected 0-repo error: {err}"
        );

        // 1-repo project (attached external repo): own checkout auto-defaults to sole repo.
        let one = sample_project(
            legal.clone(),
            vec![sample_repo("r1", "api", api.clone(), true)],
        );
        assert_eq!(
            launch::resolve_spawn_repo(Some(&one), &legal, None, true).unwrap(),
            api
        );
        assert_eq!(
            launch::resolve_spawn_repo(Some(&one), &legal, Some("api"), false).unwrap(),
            api
        );

        // Multi-repo project (N = 2): explicit `repo` works for both shared & own checkouts;
        // omitting `repo` for `own` from project root reports ambiguity listing both repos;
        // omitting `repo` when caller cwd is already inside `web` inherits `web`.
        let multi = sample_project(
            legal.clone(),
            vec![
                sample_repo("r1", "api", api.clone(), true),
                sample_repo("r2", "web", web.clone(), false),
            ],
        );
        assert_eq!(
            launch::resolve_spawn_repo(Some(&multi), &legal, Some("web"), false).unwrap(),
            web
        );
        assert_eq!(
            launch::resolve_spawn_repo(Some(&multi), &legal, Some("api"), true).unwrap(),
            api
        );
        let ambiguous = launch::resolve_spawn_repo(Some(&multi), &legal, None, true).unwrap_err();
        assert!(
            ambiguous.contains("api") && ambiguous.contains("web"),
            "ambiguity error should list attached repos: {ambiguous}"
        );
        let web_sub = web.join("src");
        std::fs::create_dir_all(&web_sub).unwrap();
        assert_eq!(
            launch::resolve_spawn_repo(Some(&multi), &web_sub, None, true).unwrap(),
            web_sub
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn zero_repo_project_lifecycle_and_multi_repo_commit_resolution() {
        use crate::server::ServerCore;
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let legal_dir = dir.path().join("legal-ops");
        let code_dir = dir.path().join("code-proj");
        let api_dir = dir.path().join("ext-api");
        let web_dir = dir.path().join("ext-web");
        init_git_repo(&api_dir);
        init_git_repo(&web_dir);
        std::fs::write(web_dir.join("web-only.txt"), "hello\n").unwrap();

        // Create a 0-repo project (default init_git: false).
        let legal = crate::server::new_project::create(
            &core,
            sikemux_calls::new_project::NewProjectParams {
                name: "Legal Ops".into(),
                space: None,
                folder: Some(legal_dir.clone()),
                init_git: false,
                repos: Vec::new(),
            },
        )
        .await
        .expect("0-repo project create");
        assert!(legal.path.is_dir());
        assert!(
            !legal.path.join(".git").exists(),
            "0-repo project must not force git init"
        );
        assert!(legal.repos.is_empty());
        let initial_identity = legal
            .identity
            .clone()
            .expect("0-repo project gets stable workspace identity");
        assert!(initial_identity.starts_with("ws:"));
        assert!(crate::server::workspace::project_repos(
            &core,
            sikemux_calls::workspace::ProjectReposParams {
                project_id: legal.id.clone(),
            },
        )
        .unwrap()
        .is_empty());

        // `git::project_repo` returns cleanly empty for a 0-repo project.
        let repo_view =
            crate::server::git::project_repo(&core, legal.path.to_string_lossy().into_owned())
                .await
                .expect("project_repo on 0-repo project");
        assert!(repo_view.repos.unwrap_or_default().is_empty());
        assert!(repo_view.repo.is_none());

        // Create a 1-repo project with init_git: true.
        let code = crate::server::new_project::create(
            &core,
            sikemux_calls::new_project::NewProjectParams {
                name: "Code Proj".into(),
                space: None,
                folder: Some(code_dir.clone()),
                init_git: true,
                repos: Vec::new(),
            },
        )
        .await
        .expect("1-repo project create");
        assert!(code.path.join(".git").exists());
        assert_eq!(code.repos.len(), 1);
        assert!(code.repos[0].primary);

        // Attach 1st external repo to Legal Ops -> identity remains stable and
        // `edits::commit::checkout_for` auto-defaults to the sole attached repo.
        let attached_api = crate::server::workspace::attach_project_repo(
            &core,
            sikemux_calls::workspace::AttachProjectRepoParams {
                project_id: legal.id.clone(),
                path: api_dir.clone(),
                name: Some("api".into()),
                primary: true,
            },
        )
        .await
        .expect("attach api repo");
        assert_eq!(attached_api.repos.len(), 1);
        assert_eq!(
            attached_api.identity.as_deref(),
            Some(initial_identity.as_str())
        );

        let api_real = sikemux_process::files::real_path(&api_dir).unwrap_or(api_dir.clone());
        let (resolved_dir, _) =
            crate::server::edits::commit::checkout_for(&core, "agent-legal", &legal.path, &[])
                .expect("1 attached repo auto-defaults for git_commit");
        assert_eq!(
            sikemux_process::files::real_path(&resolved_dir).unwrap_or(resolved_dir),
            api_real
        );

        // Attach 2nd external repo (`web`) -> empty paths is ambiguous and lists both repos,
        // while a path belonging to `web` resolves cleanly to `web`.
        let attached_both = crate::server::workspace::attach_project_repo(
            &core,
            sikemux_calls::workspace::AttachProjectRepoParams {
                project_id: legal.id.clone(),
                path: web_dir.clone(),
                name: Some("web".into()),
                primary: false,
            },
        )
        .await
        .expect("attach web repo");
        assert_eq!(attached_both.repos.len(), 2);
        assert_eq!(
            attached_both.identity.as_deref(),
            Some(initial_identity.as_str())
        );

        let ambiguous =
            crate::server::edits::commit::checkout_for(&core, "agent-legal", &legal.path, &[])
                .unwrap_err();
        assert!(
            ambiguous.contains("api") && ambiguous.contains("web"),
            "commit checkout_for ambiguity should list both repos: {ambiguous}"
        );

        let web_real = sikemux_process::files::real_path(&web_dir).unwrap_or(web_dir.clone());
        let (resolved_web, resolved_paths) = crate::server::edits::commit::checkout_for(
            &core,
            "agent-legal",
            &legal.path,
            &["web-only.txt".into()],
        )
        .expect("unique path inside attached web repo resolves cleanly");
        assert_eq!(
            sikemux_process::files::real_path(&resolved_web).unwrap_or(resolved_web),
            web_real
        );
        assert_eq!(
            resolved_paths,
            vec![web_real.join("web-only.txt").to_string_lossy().into_owned()]
        );
    }

    #[test]
    fn non_git_zero_repo_workspace_allows_auto_placement() {
        use sikemux_view::org_catalog::ProjectExecutionPolicy;

        let dir = tempfile::tempdir().unwrap();
        let non_git = dir.path().join("legal-ops");
        std::fs::create_dir_all(&non_git).unwrap();
        assert!(!crate::git::is_git_repo(&non_git));
        // Auto-omitted placement on a non-git directory must be allowed when a peer is connected.
        assert!(should_auto_place(false, None, true, false, false, &non_git));
        assert!(!should_auto_place(
            false, None, false, false, false, &non_git
        ));
        // Explicit host or ShedOnly placement is always allowed even if cwd is missing.
        assert!(should_auto_place(
            true,
            None,
            false,
            false,
            false,
            &dir.path().join("missing")
        ));
        assert!(should_auto_place(
            false,
            Some(ProjectExecutionPolicy::ShedOnly),
            false,
            false,
            false,
            &dir.path().join("missing")
        ));
        // When `repo:` was explicitly passed without `host:`, require an uncloned target repo.
        assert!(!should_auto_place(false, None, true, false, true, &non_git));
        assert!(should_auto_place(false, None, true, true, true, &non_git));
    }

    #[tokio::test]
    async fn local_spawn_clamps_viewer_and_inactive_org_projects_by_path_or_id() {
        use sikemux_view::org_catalog::{GitPermission, OrgProjectLink, OrgSyncState, ProjectRole};
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();

        let mk_org_project =
            |name: &str, role: ProjectRole, can_write: bool, org_sync_state: OrgSyncState| {
                let folder = dir.path().join(name);
                std::fs::create_dir_all(&folder).unwrap();
                (
                    folder,
                    OrgProjectLink {
                        org_id: "org_acme".into(),
                        org_name: None,
                        org_logo: None,
                        org_project_id: format!("op_{name}"),
                        slug: name.into(),
                        role,
                        can_write,
                        can_manage: false,
                        can_approve_production: false,
                        git_permission: GitPermission::Read,
                        org_sync_state,
                        execution_policy: None,
                        access_source: None,
                        via_break_glass: false,
                        vault_epoch: Some(1),
                        last_synced_at: Some(1),
                        paused: false,
                        discoverable: false,
                        pending_server_move: None,
                    },
                )
            };

        let (viewer_dir, viewer_link) = mk_org_project(
            "viewer-proj",
            ProjectRole::Viewer,
            false,
            OrgSyncState::Active,
        );
        let viewer_proj = add_project(&core, AddProjectParams::at(viewer_dir))
            .await
            .unwrap();
        let (revoked_dir, revoked_link) = mk_org_project(
            "revoked-proj",
            ProjectRole::Contributor,
            true,
            OrgSyncState::Revoked,
        );
        let revoked_proj = add_project(&core, AddProjectParams::at(revoked_dir))
            .await
            .unwrap();
        let (contrib_dir, contrib_link) = mk_org_project(
            "contrib-proj",
            ProjectRole::Contributor,
            true,
            OrgSyncState::Active,
        );
        let contrib_proj = add_project(&core, AddProjectParams::at(contrib_dir))
            .await
            .unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == viewer_proj.id {
                        p.org_project = Some(viewer_link.clone());
                    } else if p.id == revoked_proj.id {
                        p.org_project = Some(revoked_link.clone());
                    } else if p.id == contrib_proj.id {
                        p.org_project = Some(contrib_link.clone());
                    }
                }
                Ok(())
            })
            .unwrap();

        // Lookup by path (the local spawn key format that previously missed clamping).
        let viewer_path_key = viewer_proj.path.to_string_lossy().into_owned();
        let mut mode = PermissionMode::Bypass;
        launch::clamp_org_project_permission(&core, &viewer_path_key, &viewer_proj.path, &mut mode);
        assert_eq!(mode, PermissionMode::WorkspaceWrite);

        // Lookup by canonical project ID.
        let mut mode = PermissionMode::Bypass;
        launch::clamp_org_project_permission(&core, &viewer_proj.id, Path::new("/tmp"), &mut mode);
        assert_eq!(mode, PermissionMode::WorkspaceWrite);

        // Fallback lookup via cwd subdirectory when project key is unrecognized.
        let nested = revoked_proj.path.join("subdir");
        std::fs::create_dir_all(&nested).unwrap();
        let mut mode = PermissionMode::Bypass;
        launch::clamp_org_project_permission(&core, "unknown-key", &nested, &mut mode);
        assert_eq!(mode, PermissionMode::WorkspaceWrite);

        // Active contributor keeps Bypass untouched.
        let contrib_path_key = contrib_proj.path.to_string_lossy().into_owned();
        let mut mode = PermissionMode::Bypass;
        launch::clamp_org_project_permission(
            &core,
            &contrib_path_key,
            &contrib_proj.path,
            &mut mode,
        );
        assert_eq!(mode, PermissionMode::Bypass);
    }

    #[tokio::test]
    async fn legacy_org_link_and_consistent_viewer_clamping_across_spawn_launch_and_mode_switch() {
        use sikemux_view::org_catalog::OrgProjectLink;
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::remote_state::RemoteParts;
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::yolo_policy;
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        core.servers()
            .primary()
            .account
            .stand_in(sikemux_view::device::AccountInfo {
                name: Some("Member".into()),
                email: None,
                picture_hash: None,
                staff: false,
                flags: Vec::new(),
                features: None,
                last_fold_id: None,
                pending_approval: false,
                pending_approval_reason: None,
                orgs: vec![sikemux_view::device::AccountOrg {
                    id: "org_1".into(),
                    name: "Org One".into(),
                    role: sikemux_view::device::OrgRole::Member,
                    active: true,
                    preview: false,
                    hidden: false,
                    logo: None,
                }],
            });

        let add_with_json = |name: &str, link_json: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let link: OrgProjectLink = serde_json::from_str(link_json).unwrap();
            (folder, link)
        };

        // Legacy persisted JSON missing `canWrite` for active Lead and Contributor.
        let (legacy_lead_dir, legacy_lead_link) = add_with_json(
            "legacy-lead",
            r#"{"orgId":"org_1","orgProjectId":"op_lead","slug":"lead","role":"lead"}"#,
        );
        let (legacy_contrib_dir, legacy_contrib_link) = add_with_json(
            "legacy-contrib",
            r#"{"orgId":"org_1","orgProjectId":"op_contrib","slug":"contrib","role":"contributor","orgSyncState":"active"}"#,
        );
        // True Viewer, explicit `canWrite: false`, and Archived org links.
        let (viewer_dir, viewer_link) = add_with_json(
            "true-viewer",
            r#"{"orgId":"org_1","orgProjectId":"op_viewer","slug":"viewer","role":"viewer","orgSyncState":"active"}"#,
        );
        let (explicit_ro_dir, explicit_ro_link) = add_with_json(
            "explicit-ro",
            r#"{"orgId":"org_1","orgProjectId":"op_ro","slug":"ro","role":"contributor","canWrite":false,"orgSyncState":"active"}"#,
        );
        let (archived_dir, archived_link) = add_with_json(
            "archived",
            r#"{"orgId":"org_1","orgProjectId":"op_arch","slug":"arch","role":"lead","orgSyncState":"archived"}"#,
        );

        let legacy_lead = add_project(&core, AddProjectParams::at(legacy_lead_dir))
            .await
            .unwrap();
        let legacy_contrib = add_project(&core, AddProjectParams::at(legacy_contrib_dir))
            .await
            .unwrap();
        let viewer = add_project(&core, AddProjectParams::at(viewer_dir))
            .await
            .unwrap();
        let explicit_ro = add_project(&core, AddProjectParams::at(explicit_ro_dir))
            .await
            .unwrap();
        let archived = add_project(&core, AddProjectParams::at(archived_dir))
            .await
            .unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == legacy_lead.id {
                        p.org_project = Some(legacy_lead_link.clone());
                    } else if p.id == legacy_contrib.id {
                        p.org_project = Some(legacy_contrib_link.clone());
                    } else if p.id == viewer.id {
                        p.org_project = Some(viewer_link.clone());
                    } else if p.id == explicit_ro.id {
                        p.org_project = Some(explicit_ro_link.clone());
                    } else if p.id == archived.id {
                        p.org_project = Some(archived_link.clone());
                    }
                }
                Ok(())
            })
            .unwrap();

        let register_agent = |id: &str, project_id: &str, cwd: &Path| {
            core.workspaces()
                .put_agent(new_agent(
                    id.into(),
                    "antigravity".into(),
                    project_id.into(),
                    cwd.to_path_buf(),
                    PermissionMode::WorkspaceWrite,
                ))
                .unwrap();
        };
        register_agent("ag-lead", &legacy_lead.id, &legacy_lead.path);
        register_agent("ag-contrib", &legacy_contrib.id, &legacy_contrib.path);
        register_agent("ag-viewer", &viewer.id, &viewer.path);
        register_agent("ag-ro", &explicit_ro.id, &explicit_ro.path);
        register_agent("ag-arch", &archived.id, &archived.path);

        // Active legacy Lead and Contributor preserve Bypass across spawn, launch, and mode switch.
        for (proj, agent_id) in [(&legacy_lead, "ag-lead"), (&legacy_contrib, "ag-contrib")] {
            let mut mode = PermissionMode::Bypass;
            assert!(
                launch::clamp_org_project_permission(&core, &proj.id, &proj.path, &mut mode)
                    .is_none()
            );
            assert_eq!(mode, PermissionMode::Bypass);

            let (launched, reason) =
                yolo_policy::enforce_launch(&core, &proj.path, PermissionMode::Bypass, "claude");
            assert_eq!(launched, PermissionMode::Bypass);
            assert!(reason.is_none());

            assert!(
                yolo_policy::enforce_mode_switch(&core, agent_id, PermissionMode::Bypass)
                    .is_allowed()
            );
        }

        // True Viewer, explicit can_write=false, and Archived clamp consistently everywhere.
        for (proj, agent_id) in [
            (&viewer, "ag-viewer"),
            (&explicit_ro, "ag-ro"),
            (&archived, "ag-arch"),
        ] {
            let mut mode = PermissionMode::Bypass;
            let clamp_reason =
                launch::clamp_org_project_permission(&core, &proj.id, &proj.path, &mut mode);
            assert_eq!(mode, PermissionMode::WorkspaceWrite);
            assert!(clamp_reason.is_some());

            let (launched, reason) =
                yolo_policy::enforce_launch(&core, &proj.path, PermissionMode::Bypass, "claude");
            assert_eq!(launched, PermissionMode::WorkspaceWrite);
            assert!(reason.is_some());

            let switch_bypass =
                yolo_policy::enforce_mode_switch(&core, agent_id, PermissionMode::Bypass);
            assert!(!switch_bypass.is_allowed());
            assert!(switch_bypass.denied_reason().is_some());

            let switch_auto =
                yolo_policy::enforce_mode_switch(&core, agent_id, PermissionMode::Auto);
            assert!(!switch_auto.is_allowed());

            // Switching to Safe mode remains allowed.
            assert!(yolo_policy::enforce_mode_switch(
                &core,
                agent_id,
                PermissionMode::WorkspaceWrite
            )
            .is_allowed());
        }
    }

    #[tokio::test]
    async fn chat_set_permission_mode_syncs_workspace_agent_for_run_of_and_lead_of() {
        use std::sync::Arc;

        use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

        use crate::server::chat::Chat;
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let project = add_project(&core, AddProjectParams::at(project_dir))
            .await
            .unwrap();

        let agent_id = "agent-mode-sync";
        core.workspaces()
            .put_agent(new_agent(
                agent_id.into(),
                "antigravity".into(),
                project.id.clone(),
                project.path.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .unwrap();

        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "antigravity".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: project.path.clone(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, _rx) = Chat::for_core_test(Arc::downgrade(&core), launch, false);

        assert_eq!(
            core.workspaces().run_of(agent_id).unwrap().permission_mode,
            PermissionMode::WorkspaceWrite
        );

        chat.set_permission_mode(PermissionMode::Bypass);

        assert_eq!(
            chat.current_launch().permission_mode,
            PermissionMode::Bypass
        );
        assert_eq!(
            core.workspaces().agent(agent_id).unwrap().permission_mode,
            PermissionMode::Bypass
        );
        assert_eq!(
            core.workspaces().run_of(agent_id).unwrap().permission_mode,
            PermissionMode::Bypass
        );

        // Insert into live chats and verify `lead_of` also sees the switched Bypass mode.
        let inserted = core
            .chats()
            .insert(
                &core,
                chat.current_now(),
                crate::server::chat::Origin {
                    started_by: None,
                    launcher: Some("antigravity".into()),
                },
                None,
            )
            .unwrap();
        let (lead, _) = lead_of(&core, agent_id, &project.path.to_string_lossy()).unwrap();
        assert_eq!(lead.permission_mode, Some(PermissionMode::Bypass));

        // Switching the live chat back to Auto updates `current_launch`, `lead_of`, and `run_of`.
        inserted.chat.set_permission_mode(PermissionMode::Auto);
        assert_eq!(
            inserted.chat.current_launch().permission_mode,
            PermissionMode::Auto
        );
        assert_eq!(
            core.workspaces().run_of(agent_id).unwrap().permission_mode,
            PermissionMode::Auto
        );
        let (lead_after, _) = lead_of(&core, agent_id, &project.path.to_string_lossy()).unwrap();
        assert_eq!(lead_after.permission_mode, Some(PermissionMode::Auto));
    }

    #[tokio::test]
    async fn start_for_host_fail_closes_invalid_or_untracked_legacy_mode_and_clamps_provider_caps()
    {
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let mut antigravity = core
            .workspaces()
            .offered()
            .into_iter()
            .find(|launcher| launcher.agent.provider == "antigravity")
            .expect("antigravity launcher");
        antigravity.program = Some(PathBuf::from("/usr/bin/true"));
        core.workspaces().set_launchers(vec![antigravity]);

        let untracked_cwd = dir.path().join("host-projects").join("mirror-1");
        std::fs::create_dir_all(&untracked_cwd).unwrap();

        let make_plan = |agent_id: &str, mode: Option<&str>| ForHost {
            agent_id: agent_id.into(),
            name: "Worker".into(),
            lead_id: "lead-remote".into(),
            lead_name: "Lead on mac".into(),
            lead_cli: "claude".into(),
            mode: mode.map(str::to_owned),
            provider: "antigravity".into(),
            model: None,
            effort: None,
            title: None,
            reports: true,
            cwd: untracked_cwd.clone(),
            prompt: "check".into(),
            launcher: None,
            resume: None,
            dynamic_tail: None,
        };

        // Invalid mode string must fail closed with an error instead of falling back to Bypass.
        assert!(
            start_for_host(&core, make_plan("ag-bad-mode", Some("not-a-mode"))).is_err(),
            "unrecognized permission mode must fail closed"
        );

        // Legacy peer with mode: None targeting an untracked host mirror must fail closed to Safe.
        start_for_host(&core, make_plan("ag-legacy-untracked", None))
            .expect("legacy untracked start_for_host");
        let legacy_chat = core
            .chats()
            .get("ag-legacy-untracked")
            .expect("legacy chat started");
        assert_eq!(
            legacy_chat.current_launch().permission_mode,
            PermissionMode::WorkspaceWrite
        );

        // Cross-CLI Auto mode from a Claude lead targeting Antigravity (auto = false) must clamp.
        start_for_host(&core, make_plan("ag-auto-clamp", Some("auto")))
            .expect("auto cross-cli start_for_host");
        let auto_chat = core
            .chats()
            .get("ag-auto-clamp")
            .expect("auto chat started");
        assert_eq!(
            auto_chat.current_launch().permission_mode,
            PermissionMode::WorkspaceWrite
        );

        // Cross-CLI Bypass mode from a Claude lead targeting Antigravity must preserve Bypass.
        start_for_host(&core, make_plan("ag-bypass-cross-cli", Some("bypass")))
            .expect("bypass cross-cli start_for_host");
        let bypass_chat = core
            .chats()
            .get("ag-bypass-cross-cli")
            .expect("bypass cross-cli chat started");
        assert_eq!(
            bypass_chat.current_launch().permission_mode,
            PermissionMode::Bypass
        );
    }

    #[tokio::test]
    async fn project_key_enforces_viewer_clamping_for_worktree_terminal_bypass_and_board() {
        use sikemux_drivers::policy::ActionScope;
        use sikemux_view::org_catalog::OrgProjectLink;
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::board_state::BoardParts;
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::{yolo_policy, ServerCore};

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let viewer_dir = dir.path().join("viewer-proj");
        let worktree_dir = dir.path().join("external-worktree");
        std::fs::create_dir_all(&viewer_dir).unwrap();
        std::fs::create_dir_all(&worktree_dir).unwrap();

        let viewer = add_project(&core, AddProjectParams::at(viewer_dir))
            .await
            .unwrap();
        let viewer_link: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_viewer",
                "slug": "viewer-proj",
                "role": "viewer",
                "orgSyncState": "active"
            }"#,
        )
        .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == viewer.id) {
                    p.org_project = Some(viewer_link.clone());
                }
                Ok(())
            })
            .unwrap();

        // Register an agent belonging to the Viewer project whose cwd is an external worktree.
        core.workspaces()
            .put_agent(new_agent(
                "ag-wt-viewer".into(),
                "claude".into(),
                viewer.id.clone(),
                worktree_dir.clone(),
                PermissionMode::Bypass,
            ))
            .unwrap();

        // Launch clamping via project_key must fire even though cwd is outside viewer.path.
        let (clamped, reason) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&viewer.id),
            &worktree_dir,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(clamped, PermissionMode::WorkspaceWrite);
        assert!(reason.is_some());

        // Terminal bypass arg stripping via project_key must strip flags in external worktrees.
        let mut args = vec![
            "--dangerously-skip-permissions".to_owned(),
            "--model".to_owned(),
            "opus".to_owned(),
        ];
        assert!(yolo_policy::enforce_terminal_args_for_project(
            &core,
            Some(&viewer.id),
            &worktree_dir,
            &mut args
        )
        .is_some());
        assert_eq!(args, vec!["--model", "opus"]);

        // Runtime bypass approval gate must deny Viewer agents even from external worktrees.
        assert!(
            !yolo_policy::check_agent_bypass(&core, "ag-wt-viewer", ActionScope::Internal)
                .is_allowed()
        );

        // Board launch hook must also clamp Viewer projects and return a warning notice.
        let (board_mode, board_notice) = (core.board_above().enforce_launch_mode)(
            &core,
            Some(&viewer.id),
            &worktree_dir,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(board_mode, PermissionMode::WorkspaceWrite);
        assert!(board_notice.is_some());
    }

    #[tokio::test]
    async fn repo_free_project_creation_and_startup_succeeds_without_folder_or_git() {
        use crate::server::device_view::DeviceViewCore;
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();

        let project = crate::server::new_project::create(
            &core,
            sikemux_calls::new_project::NewProjectParams {
                name: "Quarterly Planning".into(),
                space: None,
                folder: None,
                init_git: false,
                repos: Vec::new(),
            },
        )
        .await
        .expect("repo-free project creation must succeed without folder or git");

        assert!(project.path.is_dir());
        assert!(core.workspaces().is_managed_project(&project.path));
        assert!(!project.path.join(".git").exists());
        assert!(!project.has_repos());
        assert!(!crate::server::launching::project_has_git(
            &core,
            &project.path
        ));
        assert!(
            !core
                .workspaces()
                .tracked_paths()
                .iter()
                .any(|tracked| tracked == &project.path),
            "managed repo-free project must not register for git polling"
        );

        let view = core.workspace_view();
        assert!(view.projects.iter().any(|p| p.id == project.id));

        let mut launch = sikemux_wire::protocol::ChatLaunch {
            agent_id: "agent-repo-free".into(),
            provider: "claude".into(),
            cwd: project.path.clone(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: sikemux_wire::protocol::PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        crate::server::launching::own_tools(&core, &mut launch);
        assert_eq!(
            launch
                .env
                .get(sikemux_process::vars::PROJECT_GIT)
                .map(String::as_str),
            Some("0")
        );

        // Attaching a real git repo flips the structural git signal without changing project identity.
        let ext_repo = dir.path().join("attached-repo");
        init_git_repo(&ext_repo);
        let attached = crate::server::workspace::attach_project_repo(
            &core,
            sikemux_calls::workspace::AttachProjectRepoParams {
                project_id: project.id.clone(),
                path: ext_repo,
                name: Some("attached".into()),
                primary: true,
            },
        )
        .await
        .expect("attach git repo to managed project");
        assert!(attached.has_repos());
        assert!(crate::server::launching::project_has_git(
            &core,
            &attached.path
        ));
        let mut git_launch = launch.clone();
        crate::server::launching::own_tools(&core, &mut git_launch);
        assert_eq!(
            git_launch
                .env
                .get(sikemux_process::vars::PROJECT_GIT)
                .map(String::as_str),
            Some("1")
        );
    }

    #[tokio::test]
    async fn repo_free_prompts_omit_git_bias_while_git_projects_retain_them() {
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();

        let repo_free = crate::server::new_project::create(
            &core,
            sikemux_calls::new_project::NewProjectParams {
                name: "Vendor Renewals".into(),
                space: None,
                folder: None,
                init_git: false,
                repos: Vec::new(),
            },
        )
        .await
        .expect("create repo-free project");

        let git_dir = dir.path().join("code-service");
        let git_backed = crate::server::new_project::create(
            &core,
            sikemux_calls::new_project::NewProjectParams {
                name: "Code Service".into(),
                space: None,
                folder: Some(git_dir),
                init_git: true,
                repos: Vec::new(),
            },
        )
        .await
        .expect("create git-backed project");

        // 1. @Chief brief scrubs git/build/landing bias on repo-free projects and retains it on git projects.
        let free_chief = crate::server::chief::brief(&core, &repo_free.path);
        for forbidden in [
            "landing",
            "builds",
            "tests",
            "docker",
            "gpu",
            "git_commit",
            "worktree",
        ] {
            assert!(
                !free_chief.contains(forbidden),
                "repo-free @Chief brief must omit '{forbidden}': {free_chief}"
            );
        }
        let git_chief = crate::server::chief::brief(&core, &git_backed.path);
        for required in ["landing", "builds", "tests", "docker"] {
            assert!(
                git_chief.contains(required),
                "git-backed @Chief brief must retain '{required}': {git_chief}"
            );
        }

        // 2. Tool instructions omit git_commit/build wording on repo-free and retain them on git-backed.
        let free_tools = crate::server::launching::tool_instructions(
            &core,
            "antigravity",
            "agent-free",
            &repo_free.path,
        )
        .await;
        assert!(!free_tools.contains("git_commit"));
        assert!(!free_tools.contains("Agents & Git"));
        assert!(!free_tools.contains("servers/builds/watchers"));

        let git_tools = crate::server::launching::tool_instructions(
            &core,
            "antigravity",
            "agent-git",
            &git_backed.path,
        )
        .await;
        assert!(git_tools.contains("git_commit"));
        assert!(git_tools.contains("Agents & Git"));

        // 3. Worker task envelope omits `land` on repo-free and keeps `land` on git-backed.
        core.names().give(
            crate::server::names::Starting {
                agent_id: "worker-free",
                project: repo_free.path.to_string_lossy().into_owned(),
                provider: Some("claude"),
                resume_id: None,
            },
            std::collections::HashSet::new(),
        );
        let free_task = crate::server::messages::task_with_tail(
            &core,
            "worker-free",
            "chief-free",
            "Chief",
            "claude",
            true,
            "Draft the vendor renewal memo.".into(),
            None,
        );
        assert!(free_task.contains("waiting on a trigger or worker"));
        assert!(!free_task.contains("trigger, land, or worker"));

        core.names().give(
            crate::server::names::Starting {
                agent_id: "worker-git",
                project: git_backed.path.to_string_lossy().into_owned(),
                provider: Some("claude"),
                resume_id: None,
            },
            std::collections::HashSet::new(),
        );
        let git_task = crate::server::messages::task_with_tail(
            &core,
            "worker-git",
            "chief-git",
            "Chief",
            "claude",
            true,
            "Fix the build script.".into(),
            None,
        );
        assert!(git_task.contains("waiting on a trigger, land, or worker"));
    }

    #[tokio::test]
    async fn remote_cross_cli_spawn_and_resumed_worker_inherit_lead_mode() {
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::workspace::{
            add_project, clamp_for_provider, AddProjectParams, AddProjectParamsExt, Lead,
        };
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project_dir = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let _project = add_project(&core, AddProjectParams::at(project_dir.clone()))
            .await
            .unwrap();

        // 1. Cross-CLI remote spawn: Claude lead in Bypass spawning an Antigravity worker
        //    preserves Bypass across providers.
        let claude_bypass = Lead {
            provider: "claude".into(),
            launch: None,
            launcher: None,
            permission_mode: Some(PermissionMode::Bypass),
        };
        let wanted = core
            .workspaces()
            .worker_permission_mode(&claude_bypass, "antigravity");
        assert_eq!(wanted, PermissionMode::Bypass);
        assert_eq!(
            clamp_for_provider("antigravity", wanted),
            PermissionMode::Bypass
        );

        // 2. Cross-CLI remote spawn: Claude lead in Auto spawning a non-Auto Antigravity worker
        //    clamps cleanly to Safe (WorkspaceWrite).
        let claude_auto = Lead {
            provider: "claude".into(),
            launch: None,
            launcher: None,
            permission_mode: Some(PermissionMode::Auto),
        };
        assert_eq!(
            core.workspaces()
                .worker_permission_mode(&claude_auto, "antigravity"),
            PermissionMode::WorkspaceWrite
        );

        // 3. Resumed worker inherits current lead mode (no downward ratchet from an older Safe
        //    session, and no upward escalation when a Safe lead resumes an older YOLO worker).
        let safe_lead = Lead {
            provider: "claude".into(),
            launch: None,
            launcher: None,
            permission_mode: Some(PermissionMode::WorkspaceWrite),
        };
        assert_eq!(
            core.workspaces()
                .worker_permission_mode(&safe_lead, "antigravity"),
            PermissionMode::WorkspaceWrite
        );
    }

    #[test]
    fn batch_spawn_prepares_shared_context_and_auto_groups_two_or_more_workers() {
        let req = HarnessRequest {
            method: "agent.spawn".to_owned(),
            params: json!({
                "title": "Codebase sweep",
                "prompt": "Shared context: check error paths.",
                "role": "leaf",
                "tasks": [
                    { "title": "Core audit", "prompt": "Inspect crates/sikemux-core" },
                    { "title": "Host audit", "prompt": "Inspect crates/sikemux-host", "role": "verify" }
                ]
            }),
            project: "/tmp/proj".to_owned(),
            agent_id: Some("chief-1".to_owned()),
            id: "req-1".to_owned(),
        };
        let prepared = prepare_batch_requests(&req).expect("valid batch");
        assert!(prepared.auto_grouped);
        assert!(prepared.any_reports);
        let group = prepared.group.expect("auto group must attach for 2+ tasks");
        assert!(group.id.starts_with("codebase-sweep-"), "{}", group.id);
        assert_eq!(prepared.children.len(), 2);

        let first = &prepared.children[0].0.params;
        assert_eq!(first["role"], "leaf");
        assert_eq!(first["group"], group.id);
        assert_eq!(
            first["prompt"],
            "Shared context: check error paths.\n\nInspect crates/sikemux-core"
        );

        let second = &prepared.children[1].0.params;
        assert_eq!(second["role"], "verify");
        assert_eq!(second["group"], group.id);

        // Single-task batch does not auto-create an unnecessary barrier.
        let single_req = HarnessRequest {
            params: json!({
                "tasks": [{ "title": "Solo", "prompt": "Check one file" }]
            }),
            ..req.clone()
        };
        let single = prepare_batch_requests(&single_req).expect("single batch");
        assert!(!single.auto_grouped);
        assert!(single.group.is_none());

        // Two-task batch with only 1 reporting worker does not auto-group (requires >= 2 reporting).
        let one_reporter_req = HarnessRequest {
            params: json!({
                "tasks": [
                    { "title": "Reporter", "prompt": "Check A", "report": true },
                    { "title": "Silent", "prompt": "Check B", "report": false }
                ]
            }),
            ..req.clone()
        };
        let one_reporter = prepare_batch_requests(&one_reporter_req).expect("valid mixed batch");
        assert!(!one_reporter.auto_grouped);
        assert!(one_reporter.group.is_none());
        assert_eq!(one_reporter.reporting_count, 1);

        // Atomic validation rejects invalid task before any worker starts.
        let bad_req = HarnessRequest {
            params: json!({
                "tasks": [
                    { "title": "Good", "prompt": "ok" },
                    { "title": "Missing prompt", "prompt": "   " }
                ]
            }),
            ..req
        };
        assert!(prepare_batch_requests(&bad_req).is_err());

        // Read-only classification includes `leaf` and explicit `readOnly: true`, but never `checkout: "own"`.
        assert!(is_read_only_worker(&json!({ "role": "leaf" }), false));
        assert!(is_read_only_worker(&json!({ "readOnly": true }), false));
        assert!(!is_read_only_worker(&json!({ "role": "leaf" }), true));
    }
}
