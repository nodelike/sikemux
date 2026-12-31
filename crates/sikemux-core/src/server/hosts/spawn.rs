//! `agent_spawn` with `host`: the lead's host names the worker, counting the
//! whole team, and hands the linked host the task and the lead's code. That
//! host starts the worker on its own agent sign-ins, which never cross hosts,
//! in its own checkout. Each time the worker's turn ends, its new commits come
//! back before its report.

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::agent_accounts::status::AgentStatus as AccountStatus;
use crate::agent_accounts::{allocate, by_hand, usage};
use crate::cli::protocol::{is_tool_agent_id, HarnessRequest};
use crate::server::agent_accounts::{placement, Placing};
use crate::server::workspace::LauncherId;
use sikemux_wire::protocol::AgentStatus;

use super::super::connection::blocking;
use super::super::follow::Happened;
use super::super::names::{Adopted, Worker};
use super::super::remote::StoredLink;
use super::super::spawn::{self as local, ForHost};
use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::code::{self, Checked, Code, CodeMode, Packed};
use super::link::{Received, Refusal};
use super::route::pin;
use super::team::{Foreign, RemoteOrgPolicy, Role, Tree, WorkerSpec};
use super::workspace_sync;
use super::{call, find, name_of, post, Failed, Sending, Stands};

/// Under the minute an agent's tool call may take.
pub(super) const SPAWN_WAIT: Duration = Duration::from_secs(50);
/// Decoupled reply budget when a spawn round carries a git bundle or workspace snapshot archive
/// (body streaming itself is stall-bounded per chunk in `hosts/link.rs`).
pub(super) const BUNDLE_TRANSFER_WAIT: Duration = Duration::from_secs(300);
/// How often a host is asked again whether a worker it may be starting has started.
const PENDING_AGAIN: Duration = Duration::from_secs(20);
pub(super) const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_RESEARCH_CATCHUP_CARDS: usize = 32;
const MAX_RESEARCH_CATCHUP_BYTES: usize = 128 * 1024;
const MAX_PROPAGATED_LINEAGE: usize = 256;

pub(crate) fn collect_lead_lineage(
    core: &Core,
    lead_id: &str,
) -> Vec<crate::server::names::LineageEntry> {
    let mut active = core.open_agents();
    for foreign in core.hosts().team.all() {
        if core.hosts().connected(&foreign.host).is_some() {
            active.insert(foreign.agent_id);
        }
    }
    let mut entries = core
        .names()
        .lineage_for_lead(lead_id, &active, MAX_PROPAGATED_LINEAGE);
    if entries.len() < MAX_PROPAGATED_LINEAGE {
        let mut seen: std::collections::HashSet<String> =
            entries.iter().map(|e| e.agent_id.clone()).collect();
        for extra in core.hosts().team.lineage_entries(
            lead_id,
            |host| core.hosts().connected(host).is_some(),
            MAX_PROPAGATED_LINEAGE,
        ) {
            if entries.len() >= MAX_PROPAGATED_LINEAGE {
                break;
            }
            if seen.insert(extra.agent_id.clone()) {
                entries.push(extra);
            }
        }
    }
    entries
}

pub(crate) fn apply_lead_lineage(
    core: &Core,
    lead_id: &str,
    entries: Vec<crate::server::names::LineageEntry>,
) {
    if !is_tool_agent_id(lead_id) || entries.is_empty() {
        return;
    }
    // Deduplicate by agent_id before building the parent map, reject `lead_id` itself,
    // and require every propagated entry to have a valid non-self parent.
    let mut seen_ids = std::collections::HashSet::new();
    let valid: Vec<_> = entries
        .into_iter()
        .take(MAX_PROPAGATED_LINEAGE)
        .filter(|entry| {
            let Some(parent) = entry.lead.as_deref() else {
                return false;
            };
            is_tool_agent_id(&entry.agent_id)
                && entry.agent_id != lead_id
                && is_tool_agent_id(parent)
                && parent != entry.agent_id
                && seen_ids.insert(entry.agent_id.clone())
        })
        .collect();
    let parents: std::collections::HashMap<&str, &str> = valid
        .iter()
        .filter_map(|entry| {
            entry
                .lead
                .as_deref()
                .map(|parent| (entry.agent_id.as_str(), parent))
        })
        .collect();
    let open = core.open_agents();
    let owned_outside_lead = |id: &str| -> bool {
        id != lead_id
            && (open.contains(id)
                || core.hosts().team.knows(id)
                || core.names().is_owned_outside_lead(id, lead_id))
    };
    // Every accepted entry and every intermediate parent strictly below `lead_id` must
    // chain cleanly to `lead_id` without touching any locally known agent outside `lead_id`.
    let under_lead = |start: &str| -> bool {
        if start == lead_id || owned_outside_lead(start) {
            return false;
        }
        let mut seen = std::collections::HashSet::from([start]);
        let mut current = start;
        while let Some(&parent) = parents.get(current) {
            if parent == lead_id {
                return true;
            }
            if owned_outside_lead(parent) || !seen.insert(parent) {
                return false;
            }
            current = parent;
        }
        false
    };
    let filtered: Vec<_> = valid
        .iter()
        .filter(|entry| under_lead(&entry.agent_id))
        .cloned()
        .collect();
    core.names().record_lineages(lead_id, filtered);
}

/// Lightweight Iroh delta catchup carried on `hosts/spawn` so remote workers (`temple` / Org
/// Sheds) materialize fresh Living Topic Cards into their own OS-local disposable Markdown mirror
/// before their first turn, without ever passing the lead host's local OS cache path across hosts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResearchDeltaCatchup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_store_key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topic_cards: Vec<crate::server::memory::research::TopicCard>,
}

pub(crate) fn collect_research_delta_catchup(
    core: &Core,
    project: &str,
) -> Option<ResearchDeltaCatchup> {
    let scopes = crate::server::memory::sources::resolve_project_source_scopes(core, project);
    if scopes.is_empty() {
        return None;
    }
    let store_keys: Vec<String> = scopes
        .into_iter()
        .map(|(k, _)| k)
        .filter(|k| !crate::server::memory::mirror::is_restricted_billing_store_key(k))
        .collect();
    let project_store_key = core.memory().project_store_key(project);
    let db = core.memory().db().locked();
    let topic_cards: Vec<_> = crate::server::memory::research::collect_recent_topic_cards_conn(
        db.connection(),
        &store_keys,
        MAX_RESEARCH_CATCHUP_CARDS,
        MAX_RESEARCH_CATCHUP_BYTES,
    )
    .into_iter()
    .filter(|card| {
        !crate::server::memory::mirror::is_restricted_for_general_org_surface(
            db.connection(),
            "topic_card",
            &card.card_id,
            &card.store_key,
            card.org_id.as_deref(),
        )
    })
    .collect();
    if topic_cards.is_empty() {
        return None;
    }
    Some(ResearchDeltaCatchup {
        project_store_key: (!project_store_key.is_empty()).then_some(project_store_key),
        topic_cards,
    })
}

pub(crate) fn apply_research_delta_catchup(
    core: &Core,
    project: &str,
    delta: &ResearchDeltaCatchup,
) -> Vec<std::path::PathBuf> {
    if delta.topic_cards.is_empty() {
        return Vec::new();
    }
    let local_scopes = crate::server::memory::sources::resolve_project_source_scopes(core, project);
    let local_project_key = core.memory().project_store_key(project);
    let local_org_ids: std::collections::BTreeSet<String> = local_scopes
        .iter()
        .filter_map(|(_, org)| org.clone())
        .collect();
    let local_project_org_id = local_scopes
        .iter()
        .find(|(k, _)| k == &local_project_key)
        .and_then(|(_, org)| org.clone());

    let mut dirty_scopes: Vec<(String, Option<String>)> = Vec::new();
    {
        let db = core.memory().db().locked();
        let conn = db.connection();
        for card in delta.topic_cards.iter().take(MAX_RESEARCH_CATCHUP_CARDS) {
            if crate::server::memory::mirror::is_restricted_billing_store_key(&card.store_key) {
                continue;
            }
            let mut remapped = card.clone();
            let direct_scope_permitted = local_scopes
                .iter()
                .any(|(k, org)| k == &remapped.store_key && org == &remapped.org_id);
            if !direct_scope_permitted {
                let is_lead_project_card = delta
                    .project_store_key
                    .as_deref()
                    .is_some_and(|pk| pk == remapped.store_key);
                let cross_org_conflict = !local_org_ids.is_empty()
                    && remapped
                        .org_id
                        .as_deref()
                        .is_some_and(|org| !local_org_ids.contains(org));
                if cross_org_conflict {
                    continue;
                }
                if is_lead_project_card
                    || remapped.store_key.starts_with("org:")
                    || remapped.store_key.starts_with("space:")
                {
                    if local_project_key.is_empty() {
                        continue;
                    }
                    remapped.store_key = local_project_key.clone();
                    remapped.project_key = Some(local_project_key.clone());
                    remapped.org_id = local_project_org_id.clone();
                } else {
                    continue;
                }
            }
            if let Ok((merged, _changed)) =
                crate::server::memory::research::upsert_merged_topic_card_conn(conn, &remapped)
            {
                dirty_scopes.push((merged.store_key, merged.org_id));
            }
        }
    }

    crate::server::memory::mirror::sync_dirty_scopes_for_core(core, &dirty_scopes)
}

fn text<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

pub(crate) async fn spawn(
    core: &Arc<Core>,
    request: &HarnessRequest,
    host: &str,
    prompt: String,
    batch_slot: Option<crate::server::messages::group::PendingBatchSlot>,
) -> Result<Value, String> {
    if let Some(wanted) = text(&request.params, "resume") {
        return super::reopen::reopen(core, request, Some(host), wanted, prompt).await;
    }
    let link = find(core, host)?;
    spawn_on(core, request, link, prompt, None, None, batch_slot).await
}

pub(crate) async fn spawn_on(
    core: &Arc<Core>,
    request: &HarnessRequest,
    link: StoredLink,
    prompt: String,
    placed_because: Option<String>,
    chosen: Option<super::place::ChosenCli>,
    mut batch_slot: Option<crate::server::messages::group::PendingBatchSlot>,
) -> Result<Value, String> {
    let lead_id = request
        .agent_id
        .clone()
        .ok_or("agent_spawn needs the calling agent's id")?;
    let params = &request.params;
    if text(params, "mode") == Some("terminal") {
        return Err("an agent on another host runs as a chat; leave out mode".into());
    }
    if text(params, "provider").is_some() {
        return Err(
            "a worker on another host runs on that host's own sign-ins; leave out provider".into(),
        );
    }
    let explicit_model = text(params, "model").map(str::to_owned);
    let explicit_effort = text(params, "effort").map(str::to_owned);
    let role_param = text(params, "role").map(str::to_owned);
    let reports = !matches!(params.get("report"), Some(Value::Bool(false)));
    let uncommitted = matches!(params.get("uncommitted"), Some(Value::Bool(true)));
    let own_requested = matches!(params.get("checkout"), Some(Value::String(c)) if c == "own");
    let read_only = !uncommitted && local::is_read_only_worker(params, own_requested);
    let group_spec = crate::server::messages::group::parse_group_spec(params)?;
    let agent_id = crate::server::names::new_agent_id();
    let task = text(params, "title").map(str::to_owned);
    struct ReadySetup<L, N> {
        lead: L,
        cwd: std::path::PathBuf,
        named: N,
        provider: String,
        model: Option<String>,
        effort: Option<String>,
        resolved_role: Option<crate::server::role_routing::ResolvedRole>,
    }
    enum TargetSetup<L, N> {
        Ready(Box<ReadySetup<L, N>>),
        AuthExpired(String),
    }
    if let Some(info) = (!request.project.is_empty())
        .then(|| core.workspaces().project_info(&request.project))
        .flatten()
    {
        crate::server::yolo_policy::refresh_if_expired_for_project_or_cwd(
            core,
            Some(&info.id),
            &info.path,
        )
        .await;
    } else {
        crate::server::yolo_policy::refresh_if_expired_for_agent(core, &lead_id).await;
    }
    let setup = {
        let (core, request, agent_id, lead_id) = (
            core.clone(),
            request.clone(),
            agent_id.clone(),
            lead_id.clone(),
        );
        let cli = text(params, "cli").map(str::to_lowercase);
        let (explicit_model, explicit_effort, role_param) = (
            explicit_model.clone(),
            explicit_effort.clone(),
            role_param.clone(),
        );
        let (link_id, link_name) = (link.id.clone(), link.name.clone());
        blocking(move || {
            let (lead, cwd) = local::lead_of(&core, &lead_id, &request.project)?;
            let (provider, model, effort, resolved_role) = if let Some(chosen) = chosen {
                (
                    chosen.cli,
                    explicit_model.or(chosen.model),
                    explicit_effort.or(chosen.effort),
                    chosen.resolved_role,
                )
            } else {
                let peer_status = core.hosts().machines.get(&link_id);
                let project = super::super::caller::project_of(&core, &request);
                if let Some(role) = role_param.as_deref() {
                    let resolved = super::super::role_routing::resolve_for_remote_status(
                        &core,
                        super::super::role_routing::RoleRequest {
                            project: &project,
                            cwd: &cwd,
                            role,
                            lead_cli: lead.cli(),
                            explicit_cli: cli.as_deref(),
                            explicit_model: explicit_model.as_deref(),
                            explicit_effort: explicit_effort.as_deref(),
                            explicit_provider: None,
                        },
                        &link_name,
                        peer_status.as_ref(),
                    )?;
                    let provider = cli.unwrap_or_else(|| resolved.cli.clone());
                    let model = explicit_model.or_else(|| resolved.model.clone());
                    let effort = explicit_effort.or_else(|| resolved.effort.clone());
                    (provider, model, effort, Some(resolved))
                } else if cli.is_none() && explicit_model.is_none() {
                    let plan = super::super::role_routing::default_placement_plan(
                        &core,
                        &project,
                        lead.cli(),
                        None,
                        None,
                        explicit_effort.as_deref(),
                    )?;
                    let picked = peer_status
                        .as_ref()
                        .and_then(|status| {
                            plan.candidates.iter().find(|candidate| {
                                candidate.provider.is_none()
                                    && crate::server::yolo_policy::allows_cli_provider(
                                        &core,
                                        &cwd,
                                        &candidate.cli,
                                    )
                                    && status.cli_room(&candidate.cli).is_some_and(|room| room > 0)
                            })
                        })
                        .or_else(|| {
                            plan.candidates.iter().find(|candidate| {
                                candidate.provider.is_none()
                                    && crate::server::yolo_policy::allows_cli_provider(
                                        &core,
                                        &cwd,
                                        &candidate.cli,
                                    )
                            })
                        })
                        .or_else(|| {
                            plan.candidates
                                .iter()
                                .find(|candidate| candidate.provider.is_none())
                        })
                        .ok_or("cli must name the agent to start, such as claude or codex")?;
                    (
                        picked.cli.clone(),
                        picked.model.clone(),
                        explicit_effort.or_else(|| picked.effort.clone()),
                        None,
                    )
                } else {
                    let provider = cli
                        .or_else(|| lead.cli().map(str::to_owned))
                        .ok_or("cli must name the agent to start, such as claude or codex")?;
                    (provider, explicit_model, explicit_effort, None)
                }
            };
            if let Some(reason) =
                crate::server::yolo_policy::check_cli_provider(&core, &cwd, &provider)
                    .denied_reason()
            {
                return Err(reason.to_owned().into());
            }
            if core
                .hosts()
                .machines
                .auth_expired_at(&link_id, &provider)
                .is_some()
                && crate::server::sign_in_asks::resolve_harness(&provider).is_some()
            {
                return Ok(TargetSetup::AuthExpired(provider));
            }
            let named = local::hire(
                &core,
                Worker {
                    agent_id: &agent_id,
                    lead: &lead_id,
                    project: None,
                    provider: &provider,
                    session: None,
                    reports,
                    task: task.as_deref(),
                },
            )?;
            Ok(TargetSetup::Ready(Box::new(ReadySetup {
                lead,
                cwd,
                named,
                provider,
                model,
                effort,
                resolved_role,
            })))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let (lead, cwd, named, provider, model, effort, resolved_role) = match setup {
        TargetSetup::AuthExpired(provider) => {
            let why = format!(
                "Sign back in to {provider} on {} to run a worker there",
                link.name
            );
            return crate::server::sign_in_asks::emit_harness_card(
                core,
                &lead_id,
                &provider,
                Some(&link),
                Some(false),
                true,
                &why,
            )
            .await;
        }
        TargetSetup::Ready(ready) => (
            ready.lead,
            ready.cwd,
            ready.named,
            ready.provider,
            ready.model,
            ready.effort,
            ready.resolved_role,
        ),
    };
    let lead_id = request.agent_id.clone().unwrap_or_default();
    if reports {
        if let Some(spec) = &group_spec {
            crate::server::messages::group::register_member_with_slot(
                core,
                &lead_id,
                &agent_id,
                &named.name,
                spec,
                batch_slot.take(),
            );
        }
    }
    crate::server::spawn::rename_in(core, &lead_id);
    let owning_project = code::project_for_cwd(core, &cwd);
    let requested_repo = text(params, "repo").map(str::to_owned);
    let workspace_id = owning_project
        .as_ref()
        .and_then(|project| project.identity.clone());
    let packed = {
        let cwd = cwd.clone();
        blocking(move || {
            if let Some(proj) = owning_project.as_ref() {
                if let Some(attached) =
                    code::resolve_uncloned_target_repo(proj, &cwd, requested_repo.as_deref())
                {
                    let mut packed = code::package_for_remote_repo(&proj.name, attached, &cwd)?;
                    if read_only {
                        packed.code.read_only = true;
                    }
                    return Ok(packed);
                }
                if let Some(req) = requested_repo.as_deref() {
                    if let Ok(attached) = proj.resolve_repo(req) {
                        if let Some(path) = attached
                            .path
                            .as_ref()
                            .filter(|p| p.is_dir() && crate::git::is_git_repo(p))
                        {
                            return if read_only {
                                code::package_for_read_only(path, workspace_id).map_err(Into::into)
                            } else {
                                code::package_for_with_workspace(path, uncommitted, workspace_id)
                                    .map_err(Into::into)
                            };
                        }
                    }
                }
            }
            if read_only {
                code::package_for_read_only(&cwd, workspace_id).map_err(Into::into)
            } else {
                code::package_for_with_workspace(&cwd, uncommitted, workspace_id)
                    .map_err(Into::into)
            }
        })
        .await
    };
    let packed = match packed {
        Ok(packed) => packed,
        Err(error) => {
            crate::server::messages::group::unregister_member_and_notify(core, &agent_id);
            core.names().forget(&agent_id);
            return Err(error.to_string());
        }
    };
    let is_remote_only = packed.code.remote_only;
    let is_read_only = packed.code.read_only;
    let is_workspace = packed.code.mode == CodeMode::WorkspaceSnapshot;
    let started_from = if is_read_only {
        format!("{}'s read-only view (no git bundle)", link.name)
    } else if packed.code.remote_only {
        let label = packed
            .code
            .repo_alias
            .as_deref()
            .unwrap_or(&packed.code.project);
        format!("{}'s local checkout of {label}", link.name)
    } else if is_workspace {
        if packed.code.zero_commit_git {
            "a workspace snapshot of your 0-commit git folder".to_owned()
        } else {
            "a workspace snapshot of your folder".to_owned()
        }
    } else {
        format!(
            "your commit {}{}",
            packed
                .code
                .commit
                .get(..packed.code.commit.len().min(10))
                .unwrap_or(&packed.code.commit),
            match (packed.code.patch.is_some(), packed.left_behind) {
                (true, _) => " with your uncommitted changes committed on top".to_owned(),
                (false, 0) => String::new(),
                (false, 1) => {
                    ", without the 1 changed file not committed in your checkout".to_owned()
                }
                (false, count) => {
                    format!(", without the {count} changed files not committed in your checkout")
                }
            }
        )
    };
    let lead_name = core
        .names()
        .name(&lead_id)
        .unwrap_or_else(|| lead_id.clone());
    let title = text(params, "title").map(str::to_owned);
    let (spawn_pack, research_delta) = {
        let (core, project, agent_id, title_str, prompt_str) = (
            core.clone(),
            request.project.clone(),
            agent_id.clone(),
            title.clone().unwrap_or_default(),
            prompt.clone(),
        );
        blocking(move || {
            let pack = local::compute_spawn_context_sync(
                &core,
                &project,
                &agent_id,
                &title_str,
                &prompt_str,
            );
            let delta = collect_research_delta_catchup(&core, &project);
            Ok((pack, delta))
        })
        .await
        .unwrap_or_default()
    };
    let cli_for_card = provider.clone();
    let lead_for_card = lead_id.clone();
    let target_project = super::super::caller::project_of(core, request);
    let project_key = if !target_project.is_empty() {
        target_project.as_str()
    } else {
        named.project.as_str()
    };
    crate::server::yolo_policy::refresh_if_expired_for_project_or_cwd(
        core,
        Some(project_key),
        &cwd,
    )
    .await;
    let clamped_mode = remote_worker_permission_mode(core, &lead, project_key, &cwd, &provider);
    let (org_id, org_policy) =
        crate::server::yolo_policy::resolve_org_and_policy_for_project_or_cwd(
            core,
            Some(project_key),
            &cwd,
        );
    let Handed {
        name,
        answer,
        pending,
    } = match hand_over(
        core,
        &link,
        Handing {
            agent_id: agent_id.clone(),
            name: named.name.clone(),
            provider,
            project: named.project.clone(),
            lead: LeadParams {
                agent_id: lead_id,
                name: lead_name,
                cli: lead.provider.clone(),
                mode: Some(clamped_mode.as_str().to_owned()),
            },
            model,
            effort,
            title,
            reports,
            prompt,
            branch: text(params, "branch").map(str::to_owned),
            packed,
            wait: SPAWN_WAIT,
            // Never pass lead-host paths or lead-computed tail across hosts; executing host
            // applies `research_delta`, syncs its own OS-local mirror, and builds its own tail.
            dynamic_tail: None,
            research_delta,
            org_id,
            org_policy,
        },
    )
    .await
    {
        Ok(handed) => handed,
        Err(error) => {
            crate::server::messages::group::unregister_member_and_notify(core, &agent_id);
            if let Some(card) =
                maybe_emit_remote_auth_card(core, &lead_for_card, &link, &cli_for_card, &error)
                    .await
            {
                return card;
            }
            return Err(error);
        }
    };
    let handle = crate::server::names::at_name(&name);
    if pending {
        let mut out = json!({
            "name": handle,
            "agentId": agent_id,
            "host": link.name,
            "started": "not known yet",
            "note": format!("{} did not answer in time, so whether {handle} started on {} is not known yet. Do not start it again: Sikemux asks {} until it knows, and tells you whether it started. It starts from {started_from}.", link.name, link.name, link.name),
        });
        if let Some(fields) = out.as_object_mut() {
            if let Some(role) = &resolved_role {
                fields.insert("role".into(), role.role.clone().into());
                fields.insert("routedBecause".into(), role.routed_because.clone().into());
                if let Some(from) = &role.failover_from {
                    fields.insert("failoverFrom".into(), from.clone().into());
                }
            }
            if let Some(spec) = &group_spec {
                if reports {
                    fields.insert("group".into(), spec.id.clone().into());
                    fields.insert("groupPolicy".into(), spec.policy.as_str().into());
                    fields.insert("groupTimeoutMs".into(), spec.timeout_ms.into());
                }
            }
            if let Some(reason) = placed_because {
                fields.insert("placedBecause".into(), reason.into());
            }
        }
        let _ = local::attach_related_context(&mut out, spawn_pack);
        return Ok(out);
    }
    let branch = answer
        .get("branch")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let completion_note = if is_read_only {
        "Read-only worker: no git bundle or commit return"
    } else if is_remote_only {
        "Because this host has no local checkout of that repository, its commits stay on its remote branch (push or open a PR from there rather than landing into a local checkout)"
    } else {
        "Each time its turn ends, its new commits come back to a branch in your checkout"
    };
    let mut out = json!({
        "name": handle,
        "agentId": agent_id,
        "host": link.name,
        "cli": answer.get("cli"),
        "model": answer.get("model"),
        "reportsBack": reports,
        "note": format!(
            "{handle} is starting on {} in {}, from {started_from}, and gets your prompt once it is ready. {completion_note}{}.",
            link.name,
            if is_read_only {
                "a read-only checkout".to_owned()
            } else if branch.is_empty() {
                "a checkout of its own".to_owned()
            } else {
                format!("a checkout of its own on its branch {branch}")
            },
            if reports { " and its final answer comes to you as a message, unless it ends on something set to wake it and asks nothing" } else { "" },
        ),
    });
    if let Some(fields) = out.as_object_mut() {
        if let Some(role) = &resolved_role {
            fields.insert("role".into(), role.role.clone().into());
            fields.insert("routedBecause".into(), role.routed_because.clone().into());
            if let Some(from) = &role.failover_from {
                fields.insert("failoverFrom".into(), from.clone().into());
            }
        }
        if let Some(spec) = &group_spec {
            if reports {
                fields.insert("group".into(), spec.id.clone().into());
                fields.insert("groupPolicy".into(), spec.policy.as_str().into());
                fields.insert("groupTimeoutMs".into(), spec.timeout_ms.into());
            }
        }
        if let Some(reason) = placed_because {
            fields.insert("placedBecause".into(), reason.into());
        }
    }
    let _ = local::attach_related_context(&mut out, spawn_pack);
    Ok(out)
}

/// A worker this host named, to start on a linked host.
pub(crate) struct Handing {
    pub agent_id: String,
    pub name: String,
    pub provider: String,
    pub project: String,
    pub lead: LeadParams,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub title: Option<String>,
    pub reports: bool,
    pub prompt: String,
    pub branch: Option<String>,
    pub packed: Packed,
    pub wait: Duration,
    pub dynamic_tail: Option<String>,
    pub research_delta: Option<ResearchDeltaCatchup>,
    pub org_id: Option<String>,
    pub org_policy: Option<sikemux_drivers::policy::OrgAutonomyPolicy>,
}

pub(crate) struct Handed {
    pub name: String,
    pub answer: Value,
    /// Whether it started is not known yet; its lead hears once it is.
    pub pending: bool,
}

/// Starts a named worker on `link`, sending the code when it lacks it. When it does not
/// start, this host forgets the worker.
pub(crate) async fn hand_over(
    core: &Arc<Core>,
    link: &StoredLink,
    handing: Handing,
) -> Result<Handed, String> {
    let Handing {
        agent_id,
        name: given,
        provider,
        project,
        lead,
        model,
        effort,
        title,
        reports,
        prompt,
        branch,
        packed,
        wait,
        dynamic_tail,
        research_delta,
        org_id,
        org_policy,
    } = handing;
    let id = super::call_id();
    let now = epoch_ms();
    core.hosts().team.set_worker_spec(
        &agent_id,
        WorkerSpec {
            model: model.clone(),
            effort: effort.clone(),
            read_only: packed.code.read_only,
        },
    );
    core.hosts().team.add(Foreign {
        agent_id: agent_id.clone(),
        host: link.id.clone(),
        name: given.clone(),
        cli: provider.clone(),
        project,
        parent: Some(lead.agent_id.clone()),
        role: Role::Worker,
        status: AgentStatus::Starting,
        said: None,
        active_at: Some(now),
        last_heard: Some(now),
        repo: (!packed.code.remote_only).then_some(packed.repo.clone()),
        remote_only: packed.code.remote_only,
        landed: None,
        landed_head: None,
        branch: None,
        pending: Some(id.clone()),
        permission_mode: lead
            .mode
            .as_deref()
            .and_then(|mode| sikemux_wire::protocol::PermissionMode::parse(mode).ok()),
    });
    pin(core);
    let lead_lineage = collect_lead_lineage(core, &lead.agent_id);
    let spawn_params = SpawnParams {
        agent_id: agent_id.clone(),
        name: given.clone(),
        lead,
        cli: provider,
        model,
        effort,
        title,
        reports,
        prompt,
        branch,
        code: packed.code.clone(),
        dynamic_tail,
        research_delta,
        lead_lineage,
        org_id,
        org_policy,
    };
    let task = params_of::<asks::Spawn>(&spawn_params);
    let started = match call(core, &link.id, asks::Spawn::METHOD, task, None, wait, &id).await {
        Ok(answer) if answer.get("needs").and_then(Value::as_str) == Some("workspace") => {
            let repo = packed.repo.clone();
            match blocking(move || workspace_sync::pack_workspace(&repo).map_err(Into::into)).await
            {
                Ok((archive, _)) => {
                    let second_task = params_of::<asks::Spawn>(&spawn_params);
                    match call(
                        core,
                        &link.id,
                        asks::Spawn::METHOD,
                        second_task,
                        Some(archive.path()),
                        BUNDLE_TRANSFER_WAIT,
                        &id,
                    )
                    .await
                    {
                        Ok(answer)
                            if matches!(
                                answer.get("needs").and_then(Value::as_str),
                                Some("bundle" | "workspace")
                            ) =>
                        {
                            Err(Failed::Refused(
                                "it could not take your workspace snapshot".into(),
                            ))
                        }
                        answer => answer,
                    }
                }
                Err(error) => Err(Failed::Refused(error.to_string())),
            }
        }
        Ok(answer) if answer.get("needs").and_then(Value::as_str) == Some("bundle") => {
            if packed.code.remote_only {
                let label = packed
                    .code
                    .repo_alias
                    .as_deref()
                    .unwrap_or(&packed.code.project);
                Err(Failed::Refused(format!(
                    "{} does not have a local checkout of {label}",
                    link.name
                )))
            } else {
                let tips: Vec<String> = answer
                    .get("tips")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                let shallow_ok = answer.get("shallowOk").and_then(Value::as_bool) == Some(true);
                let (repo, commit) = (packed.repo.clone(), packed.code.commit.clone());
                match blocking(move || {
                    code::bundle_for(&repo, &commit, &tips, shallow_ok).map_err(Into::into)
                })
                .await
                {
                    Ok(built) => {
                        let mut second_params = spawn_params;
                        second_params.code.shallow_roots = built.shallow_roots;
                        let second_task = params_of::<asks::Spawn>(&second_params);
                        match call(
                            core,
                            &link.id,
                            asks::Spawn::METHOD,
                            second_task,
                            Some(built.file.path()),
                            BUNDLE_TRANSFER_WAIT,
                            &id,
                        )
                        .await
                        {
                            Ok(answer)
                                if answer.get("needs").and_then(Value::as_str)
                                    == Some("bundle") =>
                            {
                                Err(Failed::Refused(
                                    "it could not take your code from the bundle".into(),
                                ))
                            }
                            answer => answer,
                        }
                    }
                    Err(error) => Err(Failed::Refused(error.to_string())),
                }
            }
        }
        answer => answer,
    };
    let answer = match started {
        Ok(answer) => answer,
        Err(Failed::Unknown(_) | Failed::Retry(_)) => {
            settle_later(core, &link.id, &agent_id);
            return Ok(Handed {
                name: given,
                answer: Value::Null,
                pending: true,
            });
        }
        Err(error) => {
            not_started(core, &agent_id);
            return Err(format!(
                "{} did not start on {}: {error}",
                crate::server::names::at_name(&given),
                link.name
            ));
        }
    };
    Ok(Handed {
        name: started_as(core, &agent_id, &given, &answer),
        answer,
        pending: false,
    })
}

/// The worker started there, under the name its answer gives.
pub(super) fn started_as(core: &Core, agent_id: &str, given: &str, answer: &Value) -> String {
    let name = answer["name"].as_str().unwrap_or(given).to_owned();
    if name != given {
        core.names().set_name(agent_id, &name);
    }
    core.hosts().team.update(agent_id, |worker| {
        worker.name = name.clone();
        worker.pending = None;
        worker.last_heard = Some(epoch_ms());
    });
    super::changed(core);
    name
}

pub(super) fn not_started(core: &Core, agent_id: &str) {
    if let Some(worker) = core.hosts().team.remove(agent_id) {
        core.harness()
            .note_agent(&worker.project, Happened::Gone.kind(), agent_id);
    }
    core.names().forget(agent_id);
    pin(core);
    super::changed(core);
}

/// Finds out in the background whether the worker `agent_id` started on `host`.
pub(super) fn settle_later(core: &Arc<Core>, host: &str, agent_id: &str) {
    let (core, host, agent_id) = (core.clone(), host.to_owned(), agent_id.to_owned());
    sikemux_base::runtime::spawn_task(async move {
        settle_pending(&core, &host, &agent_id, PENDING_AGAIN).await
    });
}

/// Holds a worker's place among those whose start is asked after, until dropped.
struct Settling<'a> {
    core: &'a Core,
    agent_id: String,
}

impl<'a> Settling<'a> {
    fn claim(core: &'a Core, agent_id: &str) -> Option<Self> {
        let mut state = core.hosts().state.locked();
        state.settling.insert(agent_id.to_owned()).then(|| Self {
            core,
            agent_id: agent_id.to_owned(),
        })
    }
}

impl Drop for Settling<'_> {
    fn drop(&mut self) {
        self.core
            .hosts()
            .state
            .locked()
            .settling
            .remove(&self.agent_id);
    }
}

/// The workers being started on `host` whose start is not known yet find out how it went.
pub(crate) fn settle_pending_on(core: &Arc<Core>, host: &str) {
    for worker in core.hosts().team.on(host) {
        if worker.pending.is_none() {
            continue;
        }
        let (core, host) = (core.clone(), host.to_owned());
        sikemux_base::runtime::spawn_task(async move {
            settle_pending(&core, &host, &worker.agent_id, Duration::ZERO).await
        });
    }
}

/// Asks `host` what became of starting the worker `agent_id`, while it is reachable, and tells
/// its lead once that is known. A host too old to say has the worker stopped instead.
async fn settle_pending(core: &Arc<Core>, host: &str, agent_id: &str, first: Duration) {
    let Some(_settling) = Settling::claim(core, agent_id) else {
        return;
    };
    tokio::time::sleep(first).await;
    loop {
        let Some(worker) = core.hosts().team.get(agent_id) else {
            return;
        };
        let (Some(id), Some(lead)) = (worker.pending.clone(), worker.parent.clone()) else {
            return;
        };
        let place = name_of(core, host);
        let told = match super::receipt(core, host, &id).await {
            Ok(Stands::Done(Ok(answer))) => {
                let name = started_as(core, agent_id, &worker.name, &answer);
                format!(
                    "{} on {place} has started, and gets your prompt once it is ready.",
                    crate::server::names::at_name(&name)
                )
            }
            Ok(Stands::Done(Err(why))) => {
                not_started(core, agent_id);
                let msg = format!(
                    "{} did not start on {place}: {why}",
                    crate::server::names::at_name(&worker.name)
                );
                if crate::server::messages::group::fail_member(
                    core,
                    agent_id,
                    format!("failed to start on {place}: {why}"),
                    Some(msg.clone()),
                )
                .await
                {
                    return;
                }
                msg
            }
            Ok(Stands::Unknown) => {
                not_started(core, agent_id);
                let msg = format!(
                    "{} did not start on {place}: what started it never arrived there. Start it again if you still need it.",
                    crate::server::names::at_name(&worker.name)
                );
                if crate::server::messages::group::fail_member(
                    core,
                    agent_id,
                    format!("start never arrived on {place}"),
                    Some(msg.clone()),
                )
                .await
                {
                    return;
                }
                msg
            }
            Err(Failed::Refused(_)) => {
                super::route::stop_worker(core, agent_id);
                not_started(core, agent_id);
                let msg = format!(
                    "{} may have started on {place}, but {place} runs an older Sikemux that cannot say, so Sikemux stopped it there. Start it again if you still need it.",
                    worker.name
                );
                if crate::server::messages::group::fail_member(
                    core,
                    agent_id,
                    format!("peer {place} rejected start status check"),
                    Some(msg.clone()),
                )
                .await
                {
                    return;
                }
                msg
            }
            Ok(Stands::Running) | Err(_) => {
                if core.hosts().connected(host).is_none() {
                    return;
                }
                tokio::time::sleep(PENDING_AGAIN).await;
                continue;
            }
        };
        super::route::notice(core, lead, told);
        return;
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeadParams {
    pub agent_id: String,
    pub name: String,
    #[serde(default)]
    pub cli: String,
    pub mode: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SpawnParams {
    agent_id: String,
    name: String,
    lead: LeadParams,
    cli: String,
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    reports: bool,
    prompt: String,
    #[serde(default)]
    branch: Option<String>,
    code: Code,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dynamic_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    research_delta: Option<ResearchDeltaCatchup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lead_lineage: Vec<crate::server::names::LineageEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    org_policy: Option<sikemux_drivers::policy::OrgAutonomyPolicy>,
}

/// A linked host asks this one to start a worker for its agent.
pub(super) async fn start_here(
    core: &Arc<Core>,
    host: &str,
    params: SpawnParams,
    body: Option<Received>,
) -> Result<Value, String> {
    if core.host_mode().is_draining_or_standby() {
        return Err("this Org Shed is draining or in standby and not accepting new work".into());
    }
    if !is_tool_agent_id(&params.agent_id) || !is_tool_agent_id(&params.lead.agent_id) {
        return Err("that is not an agent id".into());
    }
    if params.prompt.trim().is_empty() || params.prompt.len() > MAX_PROMPT_BYTES {
        return Err("the prompt is empty or too long".into());
    }
    if params.cli.trim().is_empty() {
        return Err("the worker needs a cli".into());
    }
    if core.names().get(&params.agent_id).is_some() {
        return Err("that agent already runs here".into());
    }
    let _governor_permit = super::super::swarm_safety::admit_spawn(
        core,
        super::super::swarm_safety::SpawnTicketRequest {
            agent_id: Some(params.agent_id.clone()),
            lead_id: Some(params.lead.agent_id.clone()),
            lead_name: Some(super::super::names::at_name(&params.lead.name)),
            project: params.code.project.clone(),
            title: params
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| params.name.clone()),
            cli: Some(params.cli.clone()),
            read_only: params.code.read_only,
        },
    )
    .await?;
    let host_name = name_of(core, host);
    let cli = params.cli.trim().to_lowercase();
    {
        let book = core.workspaces().accounts().unwrap_or_default();
        if book.smart_for(&cli) {
            super::super::agent_accounts::freshen(core.clone(), book, cli.clone()).await;
        }
    }
    let launcher = {
        let (core, model) = (core.clone(), params.model.clone());
        blocking(move || Ok(account_here(&core, &cli, model.as_deref()))).await
    }
    .map_err(|error| error.to_string())?
    .map_err(|why| format!("{why}; {}", can_start_here(core, &params.cli)))?;
    let checked = {
        let branch = local::checkout_branch(
            params.branch.as_deref(),
            params.title.as_deref(),
            &params.prompt,
        );
        let (core, host, agent_id, code) = (
            core.clone(),
            host.to_owned(),
            params.agent_id.clone(),
            params.code.clone(),
        );
        blocking(move || {
            code::checkout(
                &core,
                &host,
                &agent_id,
                &code,
                body.as_ref().map(Received::path),
                &branch,
            )
            .map_err(Into::into)
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let (tree, cwd) = match checked {
        Checked::Needs(tips) => {
            return Ok(json!({ "needs": "bundle", "tips": tips, "shallowOk": true }))
        }
        Checked::NeedsWorkspace => return Ok(json!({ "needs": "workspace" })),
        Checked::Ready(tree, cwd) => (*tree, cwd),
    };
    let project = core.workspaces().project_of(&cwd);
    if let Some(delta) = params.research_delta.clone() {
        let (core_for_delta, project_for_delta) = (core.clone(), project.clone());
        let _ = blocking(move || {
            let _ = apply_research_delta_catchup(&core_for_delta, &project_for_delta, &delta);
            Ok(())
        })
        .await;
    }
    let lead = &params.lead;
    take_lead(core, host, lead, &project);
    apply_lead_lineage(core, &lead.agent_id, params.lead_lineage.clone());
    let _ = core
        .hosts()
        .outbox
        .take(host, |post| post.key.as_deref() == Some("team"));
    core.hosts().team.add_tree(tree.clone());
    if params.org_id.is_some() || params.org_policy.is_some() {
        core.hosts().team.set_remote_org_policy(
            &params.agent_id,
            RemoteOrgPolicy {
                org_id: params.org_id.clone(),
                policy: params.org_policy.clone(),
                cwd: cwd.clone(),
            },
        );
    }
    let plan = ForHost {
        agent_id: params.agent_id.clone(),
        name: params.name.clone(),
        lead_id: lead.agent_id.clone(),
        lead_name: format!("{} on {host_name}", lead.name),
        lead_cli: if lead.cli.is_empty() {
            "agent".to_owned()
        } else {
            lead.cli.clone()
        },
        mode: lead.mode.clone(),
        provider: params.cli.trim().to_lowercase(),
        model: params.model.clone(),
        effort: (params.effort.as_deref()).and_then(|effort| {
            crate::agent_accounts::defaults::clean_effort(&params.cli.trim().to_lowercase(), effort)
        }),
        title: params
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(|title| crate::text::clipped(title, 80)),
        reports: params.reports,
        cwd,
        prompt: params.prompt.clone(),
        launcher,
        resume: None,
        dynamic_tail: params.dynamic_tail.clone(),
    };
    if let Some(org_id) = params.org_id.as_deref() {
        crate::server::yolo_policy::refresh_if_expired_for_org(core, org_id).await;
    }
    crate::server::yolo_policy::refresh_if_expired_for_cwd(core, &plan.cwd).await;
    let started = {
        let core = core.clone();
        blocking(move || local::start_for_host(&core, plan).map_err(Into::into)).await
    };
    match started {
        Ok(mut answer) => {
            if tree.read_only {
                super::super::swarm_safety::mark_read_only(core, &params.agent_id);
            }
            if let Some(fields) = answer.as_object_mut() {
                fields.insert("branch".into(), tree.branch.clone().into());
            }
            super::changed(core);
            Ok(answer)
        }
        Err(error) => {
            core.hosts().team.remove_tree(&params.agent_id);
            core.hosts().team.remove_remote_org_policy(&params.agent_id);
            let _ = blocking(move || {
                super::route::remove_worker_tree(&tree);
                Ok(())
            })
            .await;
            Err(error.to_string())
        }
    }
}

/// The launcher a worker of `cli` starts on here: the account a new chat of it would go to.
/// Refuses only when no account is signed in. When every one is at its limit it starts on the
/// one free soonest, where it waits for the reset as any chat does, which its lead never hears
/// of. An account whose sign-in or usage was not read yet counts as able to start.
fn account_here(core: &Core, cli: &str, model: Option<&str>) -> Result<Option<String>, String> {
    let of_cli: Vec<_> = (core.workspaces().chat_launchers().into_iter())
        .filter(|launcher| launcher.agent.provider == cli)
        .collect();
    if of_cli.is_empty() {
        return Err(format!("{cli} is not set up there"));
    }
    if core.hosts().machines.is_local_auth_expired(cli) {
        return Err(format!("{cli} auth expired there"));
    }
    let is_free_plan = |launcher: &crate::server::workspace::Launcher| {
        crate::agent_accounts::is_unpaid_free_plan(
            cli,
            launcher.agent.config_path.as_deref(),
            launcher.status.as_ref(),
        )
    };
    let is_unpaid = |launcher: &crate::server::workspace::Launcher| {
        let config_path = launcher.agent.config_path.as_deref();
        let is_api_key =
            crate::agent_accounts::is_api_key_account(cli, config_path, launcher.status.as_ref());
        crate::agent_accounts::unpaid::is_unpaid(cli, config_path)
            || (!is_api_key
                && usage::last_reading(cli, config_path)
                    .is_some_and(|reading| reading.usage.is_subscription_inactive()))
    };
    let startable: Vec<_> = (of_cli.iter())
        .filter(|launcher| {
            !is_unpaid(launcher)
                && !is_free_plan(launcher)
                && match &launcher.status {
                    None => true,
                    Some(status) => status.refusal(&launcher.label).is_none(),
                }
        })
        .collect();
    if startable.is_empty() {
        let block_reason = of_cli.iter().find_map(|launcher| {
            let config_path = launcher.agent.config_path.as_deref();
            crate::agent_accounts::unpaid::reason(cli, config_path).or_else(|| {
                usage::last_reading(cli, config_path)
                    .filter(|reading| reading.usage.is_subscription_inactive())
                    .and_then(|reading| reading.usage.unavailable_reason)
            })
        });
        let free_plan = of_cli.iter().any(is_free_plan);
        let signed_out = (of_cli.iter())
            .any(|launcher| matches!(launcher.status, Some(AccountStatus::SignedOut { .. })));
        return Err(match (block_reason.as_deref(), free_plan, signed_out) {
            (Some(usage::ACCOUNT_NEEDS_VERIFICATION), _, _) => {
                format!("{cli} needs Google verification there")
            }
            (Some(usage::LICENSE_REQUIRED), _, _) => format!("{cli} has no valid license there"),
            (Some(_), _, _) => format!("{cli}'s plan is unpaid there"),
            (None, true, _) => format!("{cli} is on a Free (no paid subscription) plan there"),
            (None, false, true) => format!("{cli} is signed out there"),
            (None, false, false) => format!("{cli} does not start there"),
        });
    }
    let book = core.workspaces().accounts().unwrap_or_default();
    let chosen = LauncherId::on(cli, &book.chosen(cli)).to_string();
    if by_hand(cli) && !book.smart {
        return match startable.iter().any(|launcher| launcher.id == chosen) {
            true => Ok(Some(chosen)),
            false => Err(format!(
                "the {cli} account the person chose there is signed out, and only they may start one on another"
            )),
        };
    }
    let now = epoch_ms();
    let chat = allocate::Chat {
        model,
        person: true,
    };
    let limit_ends = |config_path: Option<&str>| -> Option<Option<u64>> {
        let reading = usage::last_reading(cli, config_path)?;
        allocate::full(&reading.usage, chat, now)
            .then(|| allocate::back_at(&reading.usage, chat, now))
    };
    let (full, room): (Vec<_>, Vec<_>) = (startable.into_iter())
        .map(|launcher| (launcher, limit_ends(launcher.agent.config_path.as_deref())))
        .partition(|(_, ends)| ends.is_some());
    if room.is_empty() {
        let soonest = (full.iter()).min_by_key(|(_, ends)| ends.flatten().unwrap_or(u64::MAX));
        return Ok(soonest.map(|(launcher, _)| launcher.id.clone()));
    }
    let room: Vec<&str> = (room.iter())
        .map(|(launcher, _)| launcher.id.as_str())
        .collect();
    let placing = Placing {
        model: model.map(str::to_owned),
        ..Placing::default()
    };
    let placed = placement(&book, cli, &placing, |profile| {
        room.contains(&LauncherId::on(cli, &profile.id).to_string().as_str())
    })
    .or_else(|| {
        super::super::agent_accounts::with_quota(&book, cli, &placing)
            .filter(|pick| room.contains(&LauncherId::on(cli, &pick.id).to_string().as_str()))
    })
    .map(|placed| LauncherId::on(cli, &placed.id).to_string());
    Ok(placed
        .or_else(|| room.contains(&chosen.as_str()).then_some(chosen))
        .or_else(|| room.first().map(|id| (*id).to_owned())))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteAuthIssue {
    MissingCli,
    SignedOut,
    AuthExpired,
}

pub(crate) fn classify_remote_auth_refusal(error: &str) -> Option<RemoteAuthIssue> {
    let lower = error.to_ascii_lowercase();
    if lower.contains("is not set up there") || lower.contains("is not installed") {
        return Some(RemoteAuthIssue::MissingCli);
    }
    if lower.contains("auth expired") || super::machine::is_auth_expired_error(error) {
        return Some(RemoteAuthIssue::AuthExpired);
    }
    if lower.contains("is signed out there")
        || lower.contains("is signed in to no account there")
        || lower.contains("account the person chose there is signed out")
    {
        return Some(RemoteAuthIssue::SignedOut);
    }
    None
}

async fn maybe_emit_remote_auth_card(
    core: &Arc<Core>,
    lead_id: &str,
    link: &StoredLink,
    cli: &str,
    error: &str,
) -> Option<Result<Value, String>> {
    let issue = classify_remote_auth_refusal(error)?;
    crate::server::sign_in_asks::resolve_harness(cli)?;
    let (missing_hint, reauth, why) = match issue {
        RemoteAuthIssue::MissingCli => (
            Some(true),
            false,
            format!(
                "Install and sign in to {cli} on {} to run a worker there",
                link.name
            ),
        ),
        RemoteAuthIssue::AuthExpired => {
            core.hosts()
                .machines
                .mark_auth_expired(&link.id, cli, epoch_ms());
            (
                Some(false),
                true,
                format!(
                    "Sign back in to {cli} on {} to run a worker there",
                    link.name
                ),
            )
        }
        RemoteAuthIssue::SignedOut => (
            Some(false),
            false,
            format!("Sign in to {cli} on {} to run a worker there", link.name),
        ),
    };
    Some(
        crate::server::sign_in_asks::emit_harness_card(
            core,
            lead_id,
            cli,
            Some(link),
            missing_hint,
            reauth,
            &why,
        )
        .await,
    )
}

/// The other clis this host can start, for a refusal of `cli`.
fn can_start_here(core: &Core, cli: &str) -> String {
    let mut others: Vec<String> = (core.workspaces().chat_launchers().into_iter())
        .filter(|launcher| launcher.agent.provider != cli.trim().to_lowercase())
        .filter(|launcher| {
            let config_path = launcher.agent.config_path.as_deref();
            let provider = &launcher.agent.provider;
            let is_api_key = crate::agent_accounts::is_api_key_account(
                provider,
                config_path,
                launcher.status.as_ref(),
            );
            !crate::agent_accounts::unpaid::is_unpaid(provider, config_path)
                && (is_api_key
                    || !usage::last_reading(provider, config_path)
                        .is_some_and(|reading| reading.usage.is_subscription_inactive()))
                && !crate::agent_accounts::is_unpaid_free_plan(
                    provider,
                    config_path,
                    launcher.status.as_ref(),
                )
        })
        .filter(|launcher| {
            (launcher.status.as_ref())
                .is_none_or(|status| status.refusal(&launcher.label).is_none())
        })
        .map(|launcher| launcher.agent.provider)
        .collect();
    others.sort_unstable();
    others.dedup();
    match others.is_empty() {
        true => "it can start no other cli".to_owned(),
        false => format!("it can start {} instead", others.join(", ")),
    }
}

/// The lead on `host` of a worker starting here is one of this host's team, named as it is there.
pub(super) fn take_lead(core: &Core, host: &str, lead: &LeadParams, project: &str) {
    if core.hosts().team.get(&lead.agent_id).is_none() {
        core.hosts().team.add(Foreign {
            agent_id: lead.agent_id.clone(),
            host: host.to_owned(),
            name: lead.name.clone(),
            cli: lead.cli.clone(),
            project: project.to_owned(),
            parent: None,
            role: Role::Lead,
            status: AgentStatus::Working,
            said: None,
            active_at: Some(epoch_ms()),
            last_heard: Some(epoch_ms()),
            repo: None,
            remote_only: false,
            landed: None,
            landed_head: None,
            branch: None,
            pending: None,
            permission_mode: lead
                .mode
                .as_deref()
                .and_then(|mode| sikemux_wire::protocol::PermissionMode::parse(mode).ok()),
        });
        core.names().adopt(
            Adopted {
                agent_id: &lead.agent_id,
                name: &lead.name,
                project: project.to_owned(),
                parent: None,
                provider: &lead.cli,
                reports: true,
                task: None,
            },
            core.open_agents(),
        );
    }
    pin(core);
}

/// Before a worker here reports to its lead on another host, its commits
/// since the last went back are sent ahead of the report.
pub(crate) async fn send_commits(core: &Arc<Core>, worker: &str) {
    let Some(tree) = core.hosts().team.tree(worker) else {
        return;
    };
    let Some(host) = core
        .names()
        .get(worker)
        .and_then(|named| named.parent)
        .and_then(|lead| core.hosts().team.get(&lead))
        .map(|lead| lead.host)
    else {
        return;
    };
    send_commits_to(core, worker, tree, &host).await;
}

async fn send_commits_to(core: &Arc<Core>, worker: &str, tree: Tree, host: &str) {
    if tree.read_only || tree.remote_only {
        return;
    }
    if tree.workspace_sync {
        if tree.zero_commit_git {
            let path = tree.path.clone();
            let sent = tree.sent.clone();
            let into = core.hosts().outbox.body_path(&format!(
                "{worker}-{}.bundle",
                uuid::Uuid::new_v4().simple()
            ));
            let into_clone = into.clone();
            let git_made =
                blocking(move || Ok(zero_commit_git_bundle(&path, sent.as_deref(), &into_clone)))
                    .await;
            match git_made {
                Ok(Ok(Some((head, count)))) => {
                    post(
                        core,
                        host,
                        Sending::new(
                            asks::CommitsReady::METHOD,
                            params_of::<asks::CommitsReady>(&code::ArrivingCommits {
                                agent_id: worker.to_owned(),
                                head: head.clone(),
                                count,
                                land: None,
                            }),
                        )
                        .keyed(format!("commits:{worker}"))
                        .pulled(into)
                        .kept()
                        .from(worker)
                        .about(worker),
                    );
                    core.hosts().team.tree_sent(worker, &head);
                    return;
                }
                Ok(Ok(None)) => {
                    let _ = std::fs::remove_file(&into);
                }
                Ok(Err(error)) => {
                    let _ = std::fs::remove_file(&into);
                    eprintln!(
                        "sikemux core: a worker's 0-commit git commits did not go back to its lead: {error}"
                    );
                    return;
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&into);
                    eprintln!(
                        "sikemux core: a worker's 0-commit git commits did not go back to its lead: {error}"
                    );
                    return;
                }
            }
        }
        let into = core
            .hosts()
            .outbox
            .body_path(&format!("{worker}-{}.wszst", uuid::Uuid::new_v4().simple()));
        let made = {
            let (tree, into) = (tree.clone(), into.clone());
            blocking(move || workspace_sync::build_delta(&tree, &into).map_err(Into::into)).await
        };
        match made {
            Ok(Some(delta)) => {
                post(
                    core,
                    host,
                    Sending::new(
                        asks::LandWorkspace::METHOD,
                        params_of::<asks::LandWorkspace>(&workspace_sync::ArrivingWorkspace {
                            agent_id: worker.to_owned(),
                            revision: delta.revision.clone(),
                            count: delta.count,
                            base_hashes: delta.base_hashes,
                            deleted: delta.deleted,
                            land: false,
                        }),
                    )
                    .keyed(format!("workspace:{worker}"))
                    .pulled(into)
                    .kept()
                    .from(worker)
                    .about(worker),
                );
                core.hosts().team.tree_sent(worker, &delta.revision);
            }
            Ok(None) => {
                let _ = std::fs::remove_file(&into);
            }
            Err(error) => {
                let _ = std::fs::remove_file(&into);
                eprintln!(
                    "sikemux core: a worker's workspace edits did not go back to its lead: {error}"
                );
            }
        }
        return;
    }
    let into = core.hosts().outbox.body_path(&format!(
        "{worker}-{}.bundle",
        uuid::Uuid::new_v4().simple()
    ));
    let made = {
        let (tree, into) = (tree.clone(), into.clone());
        blocking(move || code::commits(&tree, &into).map_err(Into::into)).await
    };
    match made {
        Ok(Some((head, count))) => {
            post(
                core,
                host,
                Sending::new(
                    asks::CommitsReady::METHOD,
                    params_of::<asks::CommitsReady>(&code::ArrivingCommits {
                        agent_id: worker.to_owned(),
                        head: head.clone(),
                        count,
                        land: None,
                    }),
                )
                .keyed(format!("commits:{worker}"))
                .pulled(into)
                .kept()
                .from(worker)
                .about(worker),
            );
            core.hosts().team.tree_sent(worker, &head);
        }
        Ok(None) => {}
        Err(error) => {
            let _ = std::fs::remove_file(&into);
            eprintln!("sikemux core: a worker's commits did not go back to its lead: {error}");
        }
    }
}

fn zero_commit_git_bundle(
    path: &std::path::Path,
    last_sent: Option<&str>,
    into: &std::path::Path,
) -> Result<Option<(String, usize)>, String> {
    let Ok(head) = crate::git::Git::quick(path).trimmed(&["rev-parse", "HEAD"]) else {
        return Ok(None);
    };
    if last_sent == Some(head.as_str()) {
        return Ok(None);
    }
    let count: usize = crate::git::Git::quick(path)
        .trimmed(&["rev-list", "--count", &head])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let bundle = code::bundle(path, &head, &[])?;
    std::fs::rename(bundle.path(), into)
        .or_else(|_| std::fs::copy(bundle.path(), into).map(drop))
        .map_err(|error| format!("could not keep the bundle: {error}"))?;
    Ok(Some((head, count)))
}

/// A worker here whose lead is on another host lands by sending its commits back with the ask,
/// and its lead's host puts them in line as it would a checkout's of its own. None when the agent
/// works in no checkout cut for a lead elsewhere.
pub(crate) fn land_at_lead(
    core: &Core,
    worker: &str,
    push: bool,
) -> Option<Result<String, String>> {
    let tree = core.hosts().team.tree(worker)?;
    Some(send_land(core, worker, tree, push))
}

/// Structured completion result for a `remote_only: true` worker whose requester has no local
/// checkout of the target repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteOnlyLandSummary {
    pub mode: &'static str,
    pub branch: String,
    pub head: String,
    pub commit_count: usize,
    pub pushed: bool,
    pub remote: Option<String>,
    pub repo_alias: Option<String>,
}

impl RemoteOnlyLandSummary {
    pub(crate) fn message(&self) -> String {
        let short = self.head.get(..9).unwrap_or(&self.head);
        let repo = self
            .repo_alias
            .as_deref()
            .map(|alias| format!(" for {alias}"))
            .unwrap_or_default();
        if self.pushed {
            format!(
                "Remote-only completion ({}): pushed {} commit(s) up to {} on branch '{}' to origin{} (no local checkout on requester host; ready to open a PR).",
                self.mode, self.commit_count, short, self.branch, repo
            )
        } else {
            format!(
                "Remote-only completion ({}): kept {} commit(s) up to {} on remote branch '{}'{} (no local checkout on requester host; pass push: true to push to origin and open a PR).",
                self.mode, self.commit_count, short, self.branch, repo
            )
        }
    }
}

/// Completes a `remote_only: true` worker without creating or sending a local git bundle.
pub(crate) fn complete_remote_only_land(
    tree: &Tree,
    push: bool,
) -> Result<RemoteOnlyLandSummary, String> {
    let head = crate::git::Git::quick(&tree.path)
        .trimmed(&["rev-parse", "HEAD"])
        .map_err(|error| format!("could not read remote checkout HEAD: {error}"))?;
    let count: usize = crate::git::Git::quick(&tree.path)
        .trimmed(&["rev-list", "--count", &format!("{}..{head}", tree.base)])
        .map_err(|error| format!("could not count commits since base: {error}"))?
        .parse()
        .unwrap_or(0);
    if count == 0 {
        return Err(
            "Nothing to land: you have no commits since this remote checkout was cut".into(),
        );
    }
    let branch = crate::git::Git::quick(&tree.path)
        .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| tree.branch.clone());
    let remote = crate::git::Git::quick(&tree.path)
        .trimmed(&["remote", "get-url", "origin"])
        .ok()
        .filter(|url| !url.is_empty());
    if push {
        if remote.is_none() {
            return Err(
                "Cannot push remote-only branch: checkout has no 'origin' remote configured".into(),
            );
        }
        let refspec = format!("HEAD:refs/heads/{branch}");
        crate::git::Git::slow(&tree.path)
            .trimmed(&["push", "-u", "origin", &refspec])
            .map_err(|error| {
                format!("could not push remote-only branch '{branch}' to origin: {error}")
            })?;
    }
    Ok(RemoteOnlyLandSummary {
        mode: "RemotePushPr",
        branch,
        head,
        commit_count: count,
        pushed: push,
        remote,
        repo_alias: tree.repo_alias.clone(),
    })
}

fn send_land(core: &Core, worker: &str, tree: Tree, push: bool) -> Result<String, String> {
    if tree.remote_only {
        let summary = complete_remote_only_land(&tree, push)?;
        core.hosts().team.tree_sent(worker, &summary.head);
        return Ok(summary.message());
    }
    let lead = (core.names().get(worker).and_then(|named| named.parent))
        .and_then(|lead| core.hosts().team.get(&lead))
        .ok_or("Your lead's host is no longer linked to this one, so your commits have nowhere to land")?;
    if tree.workspace_sync {
        if tree.zero_commit_git {
            let into = core.hosts().outbox.body_path(&format!(
                "{worker}-{}.bundle",
                uuid::Uuid::new_v4().simple()
            ));
            if let Some((head, count)) = zero_commit_git_bundle(&tree.path, None, &into)
                .inspect_err(|_| {
                    let _ = std::fs::remove_file(&into);
                })?
            {
                post(
                    core,
                    &lead.host,
                    Sending::new(
                        asks::CommitsReady::METHOD,
                        params_of::<asks::CommitsReady>(&code::ArrivingCommits {
                            agent_id: worker.to_owned(),
                            head: head.clone(),
                            count,
                            land: None,
                        }),
                    )
                    .keyed(format!("land:{worker}"))
                    .pulled(into)
                    .kept()
                    .from(worker)
                    .about(worker),
                );
                core.hosts().team.tree_sent(worker, &head);
                let short = head.get(..9).unwrap_or(&head);
                return Ok(format!(
                    "Sent your {count} new commit(s) up to {short} back to {} on {} onto a branch in the origin repository.",
                    lead.name,
                    name_of(core, &lead.host)
                ));
            }
            let _ = std::fs::remove_file(&into);
        }
        let into = core
            .hosts()
            .outbox
            .body_path(&format!("{worker}-{}.wszst", uuid::Uuid::new_v4().simple()));
        let built =
            workspace_sync::build_delta(&Tree { sent: None, ..tree }, &into).inspect_err(|_| {
                let _ = std::fs::remove_file(&into);
            })?;
        let Some(delta) = built else {
            let _ = std::fs::remove_file(&into);
            return Err(
                "Nothing to land: you have no file changes since the workspace snapshot your lead sent"
                    .into(),
            );
        };
        let count = delta.count;
        post(
            core,
            &lead.host,
            Sending::new(
                asks::LandWorkspace::METHOD,
                params_of::<asks::LandWorkspace>(&workspace_sync::ArrivingWorkspace {
                    agent_id: worker.to_owned(),
                    revision: delta.revision.clone(),
                    count,
                    base_hashes: delta.base_hashes,
                    deleted: delta.deleted,
                    land: true,
                }),
            )
            .keyed(format!("land-ws:{worker}"))
            .pulled(into)
            .kept()
            .from(worker)
            .about(worker),
        );
        core.hosts().team.tree_sent(worker, &delta.revision);
        return Ok(format!(
            "Sent your {count} workspace file change(s) back to {} on {} with blake3 baseline verification. A message tells you once they land.",
            lead.name,
            name_of(core, &lead.host)
        ));
    }
    let into = core.hosts().outbox.body_path(&format!(
        "{worker}-{}.bundle",
        uuid::Uuid::new_v4().simple()
    ));
    let since = tree
        .lead_changes
        .clone()
        .unwrap_or_else(|| tree.base.clone());
    let made = code::commits(&Tree { sent: None, ..tree }, &into).inspect_err(|_| {
        let _ = std::fs::remove_file(&into);
    })?;
    let Some((head, count)) = made else {
        return Err("Nothing to land: you have no commits since the code your lead sent".into());
    };
    post(
        core,
        &lead.host,
        Sending::new(
            asks::CommitsReady::METHOD,
            params_of::<asks::CommitsReady>(&code::ArrivingCommits {
                agent_id: worker.to_owned(),
                head: head.clone(),
                count,
                land: Some(code::Landing { since, push }),
            }),
        )
        .keyed(format!("land:{worker}"))
        .pulled(into)
        .kept()
        .from(worker)
        .about(worker),
    );
    core.hosts().team.tree_sent(worker, &head);
    let short = head.get(..9).unwrap_or(&head);
    let pushed = if push { " and pushed" } else { "" };
    Ok(format!(
        "Sent your commits up to {short} back to {} on {}, whose host puts them in line for the branch its lands go on, checked and landed{pushed} as a checkout there would be. A message tells you how it ended, naming {short}.",
        lead.name,
        name_of(core, &lead.host)
    ))
}

/// The bundle of a worker's commits that its lead's host, `host`, fetches after hearing they are
/// ready.
pub(super) fn commits_for(
    core: &Core,
    host: &str,
    wanted: code::ArrivingCommits,
) -> Result<std::path::PathBuf, Refusal> {
    if super::route::lead_host(core, &wanted.agent_id).as_deref() != Some(host) {
        return Err("that worker's lead is not on your host".into());
    }
    core.hosts()
        .outbox
        .pulled_body(host, |post| {
            post.params.get("agentId").and_then(Value::as_str) == Some(wanted.agent_id.as_str())
                && post.params.get("head").and_then(Value::as_str) == Some(wanted.head.as_str())
        })
        .filter(|path| path.is_file())
        .ok_or_else(|| "those commits no longer wait here; newer ones replaced them".into())
}

/// A worker the host its team's lead runs on named for an agent here.
#[derive(Clone)]
pub(crate) struct Hired {
    /// The linked host that named it, or none when this host did.
    pub host: Option<String>,
    pub agent_id: String,
    pub name: String,
}

/// A worker here whose team is led from another host starts a worker of its
/// own: the lead's host names it, counting the whole team.
pub(crate) async fn hire_elsewhere(
    core: &Arc<Core>,
    lead: &str,
    provider: &str,
    reports: bool,
) -> Result<Option<Hired>, String> {
    let Some(host) = super::route::lead_host(core, lead) else {
        return Ok(None);
    };
    let agent_id = crate::server::names::new_agent_id();
    let name = super::route::hire(core, &host, &agent_id, lead, provider, reports).await?;
    Ok(Some(Hired {
        host: Some(host),
        agent_id,
        name,
    }))
}

/// Resolves the permission mode for a worker spawned on a linked host, inheriting the lead's
/// mode (including YOLO for read-only workers, which stay isolated via detached worktrees and
/// zero commit return) while still enforcing provider caps and org autonomy policy.
fn remote_worker_permission_mode(
    core: &Core,
    lead: &crate::server::workspace::Lead,
    project_key: &str,
    cwd: &std::path::Path,
    provider: &str,
) -> sikemux_wire::protocol::PermissionMode {
    let wanted_mode = core.workspaces().worker_permission_mode(lead, provider);
    let (clamped_mode, _) = crate::server::yolo_policy::enforce_launch_for_project(
        core,
        Some(project_key),
        cwd,
        wanted_mode,
        provider,
    );
    clamped_mode
}

/// A worker named for a spawn that never started, which frees its name.
pub(crate) fn never_started(core: &Core, hired: &Hired) {
    match &hired.host {
        Some(host) => super::route::forget_hired(core, host, &hired.agent_id),
        None => core.names().forget(&hired.agent_id),
    }
}

#[cfg(test)]
mod remote_only_tests {
    use super::*;
    use crate::git::Git;
    use crate::server::ServerCore;

    #[test]
    fn remote_only_land_completes_without_bundles_and_pushes_when_requested() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bare = tmp.path().join("origin.git");
        let worker_dir = tmp.path().join("worker");
        std::fs::create_dir_all(&bare).expect("bare dir");
        Git::quick(&bare)
            .trimmed(&["init", "--bare", "--quiet"])
            .expect("init bare");

        Git::quick(tmp.path())
            .trimmed(&[
                "clone",
                "--quiet",
                &bare.to_string_lossy(),
                &worker_dir.to_string_lossy(),
            ])
            .expect("clone");
        Git::quick(&worker_dir)
            .trimmed(&["config", "user.email", "test@sikemux.local"])
            .expect("email");
        Git::quick(&worker_dir)
            .trimmed(&["config", "user.name", "Test"])
            .expect("name");
        std::fs::write(worker_dir.join("main.tf"), "resource \"null\" \"a\" {}\n").expect("write");
        Git::quick(&worker_dir).trimmed(&["add", "."]).expect("add");
        Git::quick(&worker_dir)
            .trimmed(&["commit", "--quiet", "-m", "init"])
            .expect("commit init");
        let base = Git::quick(&worker_dir)
            .trimmed(&["rev-parse", "HEAD"])
            .expect("base");

        Git::quick(&worker_dir)
            .trimmed(&["checkout", "--quiet", "-b", "feat/remote-tf"])
            .expect("branch");
        std::fs::write(worker_dir.join("main.tf"), "resource \"null\" \"b\" {}\n").expect("edit");
        Git::quick(&worker_dir)
            .trimmed(&["add", "."])
            .expect("add 2");
        Git::quick(&worker_dir)
            .trimmed(&["commit", "--quiet", "-m", "update tf"])
            .expect("commit 2");
        let head = Git::quick(&worker_dir)
            .trimmed(&["rev-parse", "HEAD"])
            .expect("head");

        let tree = Tree {
            agent_id: "agent-remote-tf".into(),
            repo: worker_dir.clone(),
            path: worker_dir.clone(),
            branch: "feat/remote-tf".into(),
            base,
            lead_changes: None,
            sent: None,
            workspace_sync: false,
            zero_commit_git: false,
            base_manifest: None,
            remote_only: true,
            repo_alias: Some("terraform".into()),
            read_only: false,
        };

        // 1. push: false keeps commits on remote branch without pushing or creating bundles.
        let kept = complete_remote_only_land(&tree, false).expect("remote-only keep");
        assert_eq!(kept.mode, "RemotePushPr");
        assert!(!kept.pushed);
        assert_eq!(kept.commit_count, 1);
        assert_eq!(kept.branch, "feat/remote-tf");
        assert_eq!(kept.head, head);
        assert!(kept.message().contains("RemotePushPr"));
        assert!(
            Git::quick(&bare)
                .trimmed(&["rev-parse", "--verify", "refs/heads/feat/remote-tf"])
                .is_err(),
            "branch must not be pushed when push=false"
        );

        // 2. send_land on Core with remote_only=true pushes cleanly and leaves zero outbox bundles.
        let core_dir = tmp.path().join("core");
        let core = Core::new(Default::default(), Some(&core_dir)).expect("core");
        core.hosts().team.add_tree(tree.clone());
        let msg = send_land(&core, "agent-remote-tf", tree, true).expect("remote-only push");
        assert!(msg.contains("RemotePushPr"));
        assert!(msg.contains("pushed 1 commit(s)"));
        assert_eq!(
            Git::quick(&bare)
                .trimmed(&["rev-parse", "--verify", "refs/heads/feat/remote-tf"])
                .expect("pushed branch on bare origin"),
            head
        );
        let outbox_dir = core_dir.join("host-outbox");
        let bundle_count = std::fs::read_dir(&outbox_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "bundle"))
            .count();
        assert_eq!(
            bundle_count, 0,
            "remote_only must never create local bundles"
        );
    }

    fn init_git_repo(path: &std::path::Path) {
        std::fs::create_dir_all(path).expect("repo dir");
        Git::quick(path)
            .trimmed(&["init", "--quiet"])
            .expect("git init");
        Git::quick(path)
            .trimmed(&["config", "user.email", "test@sikemux.local"])
            .expect("git email");
        Git::quick(path)
            .trimmed(&["config", "user.name", "Test"])
            .expect("git name");
        std::fs::write(path.join("README.md"), "hello\n").expect("write readme");
        Git::quick(path).trimmed(&["add", "."]).expect("git add");
        Git::quick(path)
            .trimmed(&["commit", "--quiet", "-m", "init"])
            .expect("git commit");
    }

    fn enable_test_launchers(core: &Core, dir: &std::path::Path) {
        let stub = dir.join("stub-agent.sh");
        std::fs::write(&stub, "#!/bin/sh\nexec sleep 30\n").expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
                .expect("chmod stub");
        }
        let launchers: Vec<_> = core
            .workspaces()
            .offered()
            .into_iter()
            .filter(|l| matches!(l.agent.provider.as_str(), "antigravity" | "claude"))
            .map(|mut l| {
                l.program = Some(stub.clone());
                l
            })
            .collect();
        core.workspaces().set_launchers(launchers);
    }

    fn launched_permission_mode(
        core: &Core,
        agent_id: &str,
    ) -> sikemux_wire::protocol::PermissionMode {
        use crate::server::chat_state::ChatParts;
        core.chats()
            .get(agent_id)
            .map(|chat| chat.current_launch().permission_mode)
            .or_else(|| {
                core.chats()
                    .resting_snapshot(agent_id)
                    .map(|(launch, _, _)| launch.permission_mode)
            })
            .expect("worker chat launched")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remote_readonly_worker_inherits_bypass_on_sender_and_receiver_with_isolation() {
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt, Lead};

        let tmp = tempfile::tempdir().expect("tempdir");
        let data = tmp.path().join("data");
        let repo = tmp.path().join("sikemux-repo");
        std::fs::create_dir_all(&data).expect("data dir");
        init_git_repo(&repo);

        let core = Core::new(Default::default(), Some(&data)).expect("core");
        enable_test_launchers(&core, tmp.path());
        let project = add_project(&core, AddProjectParams::at(repo.clone()))
            .await
            .expect("add project");

        // Sender side: YOLO lead spawning a remote read_only worker preserves Bypass.
        let yolo_lead = Lead {
            provider: "claude".into(),
            launch: None,
            launcher: Some("claude".into()),
            permission_mode: Some(PermissionMode::Bypass),
        };
        let sender_mode =
            remote_worker_permission_mode(&core, &yolo_lead, &project.id, &repo, "antigravity");
        assert_eq!(sender_mode, PermissionMode::Bypass);

        // Receiver side: start_here with code.read_only=true and lead.mode=Some("bypass")
        // starts in Bypass while cutting an isolated detached worktree and marking read_only.
        let packed = code::package_for_read_only(&repo, project.identity.clone()).expect("pack");
        assert!(packed.code.read_only);
        let agent_id = "agent-ro-yolo-worker".to_owned();
        let params = SpawnParams {
            agent_id: agent_id.clone(),
            name: "Yagami".into(),
            lead: LeadParams {
                agent_id: "agent-chief-lead".into(),
                name: "Chief".into(),
                cli: "claude".into(),
                mode: Some(sender_mode.as_str().to_owned()),
            },
            cli: "antigravity".into(),
            model: None,
            effort: None,
            title: Some("Inspect read-only".into()),
            reports: true,
            prompt: "Run ls and cargo --version".into(),
            branch: None,
            code: packed.code,
            dynamic_tail: None,
            research_delta: None,
            lead_lineage: Vec::new(),
            org_id: None,
            org_policy: None,
        };
        start_here(&core, "host-lead", params, None)
            .await
            .expect("remote read_only worker must start in Bypass");

        assert_eq!(
            launched_permission_mode(&core, &agent_id),
            PermissionMode::Bypass,
            "remote read_only worker must inherit YOLO (Bypass), not downgrade to Safe"
        );
        let tree = core
            .hosts()
            .team
            .tree(&agent_id)
            .expect("read_only worker tree tracked");
        assert!(tree.read_only, "tree must stay marked read_only");
        assert_ne!(
            tree.path, repo,
            "read_only worker must run in an isolated detached worktree"
        );
        assert!(
            tree.branch.is_empty(),
            "detached read_only worktree must not create a named branch"
        );
        assert!(
            crate::server::swarm_safety::is_read_only(&core, &agent_id),
            "read_only worker must be marked in swarm_safety"
        );
        crate::server::chat_state::ChatParts::chats(&*core)
            .stop_and_wait(&agent_id)
            .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remote_readonly_worker_still_clamps_under_org_yolo_policy() {
        use std::collections::HashMap;

        use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
        use sikemux_drivers::policy::ActionScope;
        use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
        use sikemux_view::workspace::SpaceInfo;
        use sikemux_wire::protocol::PermissionMode;

        use crate::server::account::OrgAutonomyPolicyRecord;
        use crate::server::remote_state::RemoteParts;
        use crate::server::workspace::{
            add_project, set_spaces, update_project, AddProjectParamsExt, Lead,
        };
        use crate::server::yolo_policy;

        let tmp = tempfile::tempdir().expect("tempdir");
        let data = tmp.path().join("data");
        let repo = tmp.path().join("acme-repo");
        std::fs::create_dir_all(&data).expect("data dir");
        init_git_repo(&repo);

        let core = Core::new(Default::default(), Some(&data)).expect("core");
        enable_test_launchers(&core, tmp.path());
        core.servers().primary().account.stand_in(AccountInfo {
            name: Some("Tester".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-acme".into(),
                name: "Acme".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        core.servers()
            .primary()
            .account
            .set_orgs_policy_reachable(true);

        let project = add_project(&core, AddProjectParams::at(repo.clone()))
            .await
            .expect("add project");
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-acme".into(),
                    name: "Acme".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .expect("set spaces");
        update_project(
            &core,
            UpdateProjectParams::space(project.id.clone(), Some("space-acme".into())),
        )
        .expect("attach project to org space");

        let yolo_lead = Lead {
            provider: "claude".into(),
            launch: None,
            launcher: Some("claude".into()),
            permission_mode: Some(PermissionMode::Bypass),
        };
        let packed = code::package_for_read_only(&repo, project.identity.clone()).expect("pack");

        // 1. Org policy `yolo_mode: "disabled"` clamps both sender and receiver.
        let mut disabled_map = HashMap::new();
        disabled_map.insert(
            "org-acme".to_owned(),
            OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("disabled".into()),
                enforce_fail_closed: false,
                ..OrgAutonomyPolicyRecord::default()
            },
        );
        core.servers()
            .primary()
            .account
            .set_autonomy_policies(disabled_map);

        assert_eq!(
            remote_worker_permission_mode(&core, &yolo_lead, &project.id, &repo, "antigravity"),
            PermissionMode::WorkspaceWrite
        );
        assert_eq!(
            remote_worker_permission_mode(&core, &yolo_lead, &project.id, &repo, "claude"),
            PermissionMode::Auto
        );

        let disabled_agent = "agent-ro-org-disabled".to_owned();
        start_here(
            &core,
            "host-lead",
            SpawnParams {
                agent_id: disabled_agent.clone(),
                name: "Veldora".into(),
                lead: LeadParams {
                    agent_id: "agent-chief-lead".into(),
                    name: "Chief".into(),
                    cli: "claude".into(),
                    mode: Some(PermissionMode::Bypass.as_str().to_owned()),
                },
                cli: "antigravity".into(),
                model: None,
                effort: None,
                title: Some("Disabled org check".into()),
                reports: true,
                prompt: "Inspect repo".into(),
                branch: None,
                code: packed.code.clone(),
                dynamic_tail: None,
                research_delta: None,
                lead_lineage: Vec::new(),
                org_id: None,
                org_policy: None,
            },
            None,
        )
        .await
        .expect("start_here with org disabled policy");
        assert_eq!(
            launched_permission_mode(&core, &disabled_agent),
            PermissionMode::WorkspaceWrite
        );

        // 2. Org policy `yolo_mode: "internal_only"` allows internal launch in Bypass while
        //    blocking ExternalOrProduction actions; adding a `read_only` shell risk cap clamps
        //    even read_only remote workers down to Safe on both sender and receiver.
        let mut internal_map = HashMap::new();
        internal_map.insert(
            "org-acme".to_owned(),
            OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("internal_only".into()),
                enforce_fail_closed: false,
                ..OrgAutonomyPolicyRecord::default()
            },
        );
        core.servers()
            .primary()
            .account
            .set_autonomy_policies(internal_map);
        assert_eq!(
            remote_worker_permission_mode(&core, &yolo_lead, &project.id, &repo, "antigravity"),
            PermissionMode::Bypass
        );
        let internal_agent = "agent-ro-org-internal".to_owned();
        start_here(
            &core,
            "host-lead",
            SpawnParams {
                agent_id: internal_agent.clone(),
                name: "Rimuru".into(),
                lead: LeadParams {
                    agent_id: "agent-chief-lead".into(),
                    name: "Chief".into(),
                    cli: "claude".into(),
                    mode: Some(PermissionMode::Bypass.as_str().to_owned()),
                },
                cli: "antigravity".into(),
                model: None,
                effort: None,
                title: Some("Internal-only org check".into()),
                reports: true,
                prompt: "Inspect repo".into(),
                branch: None,
                code: packed.code.clone(),
                dynamic_tail: None,
                research_delta: None,
                lead_lineage: Vec::new(),
                org_id: None,
                org_policy: None,
            },
            None,
        )
        .await
        .expect("start_here with internal_only policy");
        assert_eq!(
            launched_permission_mode(&core, &internal_agent),
            PermissionMode::Bypass
        );
        assert!(
            yolo_policy::check_agent_bypass(&core, &internal_agent, ActionScope::Internal)
                .is_allowed()
        );
        assert!(!yolo_policy::check_agent_bypass(
            &core,
            &internal_agent,
            ActionScope::ExternalOrProduction,
        )
        .is_allowed());

        let mut capped_map = HashMap::new();
        capped_map.insert(
            "org-acme".to_owned(),
            OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("internal_only".into()),
                max_autonomous_shell_risk: Some("read_only".into()),
                enforce_fail_closed: false,
                ..OrgAutonomyPolicyRecord::default()
            },
        );
        core.servers()
            .primary()
            .account
            .set_autonomy_policies(capped_map);
        assert_eq!(
            remote_worker_permission_mode(&core, &yolo_lead, &project.id, &repo, "antigravity"),
            PermissionMode::WorkspaceWrite
        );
        let capped_agent = "agent-ro-org-capped".to_owned();
        start_here(
            &core,
            "host-lead",
            SpawnParams {
                agent_id: capped_agent.clone(),
                name: "Benimaru".into(),
                lead: LeadParams {
                    agent_id: "agent-chief-lead".into(),
                    name: "Chief".into(),
                    cli: "claude".into(),
                    mode: Some(PermissionMode::Bypass.as_str().to_owned()),
                },
                cli: "antigravity".into(),
                model: None,
                effort: None,
                title: Some("Shell-capped org check".into()),
                reports: true,
                prompt: "Inspect repo".into(),
                branch: None,
                code: packed.code,
                dynamic_tail: None,
                research_delta: None,
                lead_lineage: Vec::new(),
                org_id: None,
                org_policy: None,
            },
            None,
        )
        .await
        .expect("start_here with shell-capped policy");
        assert_eq!(
            launched_permission_mode(&core, &capped_agent),
            PermissionMode::WorkspaceWrite
        );
        for id in [&disabled_agent, &internal_agent, &capped_agent] {
            crate::server::chat_state::ChatParts::chats(&*core)
                .stop_and_wait(id)
                .await;
        }
    }
}
