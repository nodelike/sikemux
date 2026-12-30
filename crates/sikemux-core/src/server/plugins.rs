//! The app's built-in plugins. The binary that runs the core provides them, so
//! they run here alone, with the person's own sign-ins: the window reaches them
//! through its calls, agents through their tools, and the board acts on code
//! hosts and trackers while the app is closed. Without them, as in tests, every
//! call says they are missing.

use super::connection::blocking;
use crate::git::remote::remote_urls;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::plugins::{Disabled, PluginCall, StreamCall};
pub use sikemux_calls::plugins::{PluginFailure, PluginOutcome};
use sikemux_wire::protocol::PermissionMode;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::SystemTime;

use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
pub use sikemux_plugin_api::FailureCategory;
use sikemux_plugin_api::SignInStatus;
use sikemux_process::sync::Locked;
use sikemux_view::plugins::Listed;

pub use super::plugged::manifest::{AgentTool, CodeHostSpec, Compare, Manifest, ToolFamily};
pub(crate) use super::plugged::{call, explain, is_signed_out, manifest, manifests, plugins};
pub use super::plugged::{
    Answer, ConnectedM365Account, ConnectedMailAccount, Gated, HostApiSigner, Listing, Plugins,
    Provided, Sink, StreamEvent,
};

use crate::cli::protocol::HarnessRequest;

use super::changed::Topic;
use super::connection::ClientConn;
use super::mcp_discovery::{ExternalMcpToolDoc, ExternalMcpToolHit};
use super::{Core, CoreError, CoreResult};

/// What the plugins set for an agent, terminal or task started in `cwd`,
/// asked of the project that holds it.
pub(crate) fn agent_environment(core: &Core, cwd: &Path) -> BTreeMap<String, String> {
    let Some(Provided(plugins)) = core.config().plugins else {
        return BTreeMap::new();
    };
    let project = core.workspaces().project_of(cwd);
    plugins.agent_environment(Path::new(&project))
}

/// A call from a plugin's pane. A pane signing in or out changes what its
/// plugin offers agents, so they are told to list their tools again.
pub(crate) async fn window_call(core: &Core, call: PluginCall) -> PluginOutcome {
    let outcome = match plugins(core, &call.plugin) {
        Ok(plugins) => {
            plugins
                .call(&call.plugin, &call.method, call.params.clone())
                .await
        }
        Err(failure) => Err(failure),
    };
    if let (true, Some(core)) = (outcome.is_ok(), core.arc()) {
        wrote(&core, &call.plugin, &call.method, &call.params);
    }
    tell_agents_if_theirs(core, &call.plugin);
    let recheck_ok = call.method == "status"
        && call.params.get("fresh").and_then(Value::as_bool) == Some(true)
        && outcome.is_ok();
    sign_in_moved(
        core,
        &call.plugin,
        &call.method,
        outcome.as_ref().err(),
        recheck_ok,
    );
    match outcome {
        Ok(value) => PluginOutcome::Value(value),
        Err(failure) => PluginOutcome::Failed(failure),
    }
}

pub(crate) fn tell_agents_if_theirs(core: &Core, plugin: &str) {
    if core
        .config()
        .plugins
        .is_some_and(|Provided(plugins)| plugins.offers_agent_tools(plugin))
    {
        core.harness().plugins_changed();
    }
}

/// `plugin` ran `method`; when that is a code host's write, what the core keeps of the host
/// is read again at once, and again once the service has settled.
pub(crate) fn wrote(core: &Arc<Core>, plugin: &str, method: &str, params: &Value) {
    if !manifest(core, plugin).is_some_and(|manifest| {
        manifest.code_host.is_some() && sikemux_plugin_api::codehost::writes(method)
    }) {
        return;
    }
    super::codehost::wrote(core, plugin, params);
}

pub(crate) fn set_disabled(core: &Core, disabled: Disabled) {
    if let Some(Provided(plugins)) = core.config().plugins {
        plugins.set_disabled(disabled.ids);
        core.harness().plugins_changed();
        core.changed(What::Read(Topic::Plugins));
    }
}

#[derive(Deserialize)]
pub(crate) struct SignIn {
    stream: u64,
    plugin: String,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

/// The plugin's browser sign-in as the client's stream, which sends the
/// address to open and ends once the person has signed in.
pub(crate) fn sign_in(
    core: &Arc<Core>,
    connection: Arc<ClientConn>,
    sign_in: SignIn,
) -> CoreResult<Value> {
    let plugin = if manifest(core, &sign_in.plugin).is_none()
        && !core
            .config()
            .plugins
            .is_some_and(|Provided(plugins)| plugins.is_remote_mcp(&sign_in.plugin))
    {
        let named = sign_in
            .plugin
            .strip_prefix("sikemux.")
            .unwrap_or(&sign_in.plugin);
        core.config()
            .plugins
            .and_then(|Provided(plugins)| plugins.remote_lookup(named))
            .map(|(id, _)| id)
            .unwrap_or(sign_in.plugin)
    } else {
        sign_in.plugin
    };
    let mut params = serde_json::Map::new();
    if let Some(mode) = sign_in.mode.filter(|m| !m.trim().is_empty()) {
        params.insert("mode".to_owned(), Value::String(mode));
    }
    if let Some(scope) = sign_in.scope.filter(|s| !s.trim().is_empty()) {
        params.insert("scope".to_owned(), Value::String(scope));
    }
    let params = if params.is_empty() {
        Value::Null
    } else {
        Value::Object(params)
    };
    stream(
        core,
        connection,
        StreamCall {
            stream: sign_in.stream,
            call: PluginCall {
                plugin,
                method: "signInWithBrowser".into(),
                params,
            },
        },
    )
}

#[derive(Deserialize)]
pub(crate) struct Landed {
    /// The address the browser came back to, whole or as its path and query.
    target: String,
}

/// Finishes a browser sign-in whose browser came back on another machine,
/// such as one the person opened from a host reached over SSH.
pub(crate) fn sign_in_callback(core: &Core, landed: Landed) -> CoreResult<()> {
    if landed.target.len() > 8 * 1024 {
        return Err("that is not a sign-in address".into());
    }
    plugins(core, "sign-in")
        .map_err(|failure| CoreError::from(failure.message))?
        .relay_sign_in(&landed.target)
        .map_err(CoreError::from)
}

/// Every plugin built in, each with whether its sign-in works and as whom, asked of its
/// service now. Until the app's first-run setup is done no service is asked.
pub(crate) async fn listed(core: &Core) -> Vec<Listed> {
    let disabled = disabled(core);
    let setting_up = core.window().is_open() && !core.preferences().get().onboarding_complete;
    let asked = manifests(core).into_iter().map(|manifest| {
        let offers = |method: &str| manifest.account_methods.iter().any(|named| named == method);
        let mut listed = Listed {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            enabled: !disabled.contains(&manifest.id),
            signed_in: None,
            signed_in_as: None,
            problem: None,
            browser_sign_in: false,
            sign_out: offers("signOut"),
            token_form: manifest.token_form.clone(),
            remote_mcp: None,
        };
        let browser = offers("signInWithBrowser");
        async move {
            if !listed.enabled || setting_up {
                return listed;
            }
            let checking = sikemux_plugin_api::vault::Caller {
                checking: true,
                ..Default::default()
            };
            let status = call(core, &listed.id, "status", Value::Null);
            match sikemux_plugin_api::vault::as_caller(checking, status).await {
                Ok(status) => {
                    listed.browser_sign_in =
                        browser && status.get("browserSignIn") != Some(&Value::Bool(false));
                    let status = serde_json::from_value::<SignInStatus<IgnoredAny>>(status).ok();
                    listed.signed_in = Some(
                        status
                            .as_ref()
                            .is_some_and(|status| status.configured && !status.auth_failed),
                    );
                    if let Some(status) = status {
                        listed.signed_in_as = status.signed_in_as;
                        listed.problem = status.message;
                    }
                }
                Err(failure) if failure.category == FailureCategory::UnknownMethod => {}
                Err(failure) => {
                    listed.signed_in = Some(false);
                    listed.problem = Some(failure.message);
                }
            }
            listed
        }
    });
    let mut all = futures_util::future::join_all(asked).await;
    if let Some(Provided(plugins)) = core.config().plugins {
        all.extend(plugins.remote_listed(setting_up).await);
    }
    all
}

/// Whether `plugin` (built-in or Remote MCP) is currently signed in, asked of it alone.
pub(crate) async fn signed_in(core: &Core, plugin: &str) -> bool {
    let checking = sikemux_plugin_api::vault::Caller {
        checking: true,
        ..Default::default()
    };
    let status = call(core, plugin, "status", json!({ "fresh": true }));
    match sikemux_plugin_api::vault::as_caller(checking, status).await {
        Ok(status) => serde_json::from_value::<SignInStatus<IgnoredAny>>(status)
            .is_ok_and(|status| status.configured && !status.auth_failed),
        Err(_) => false,
    }
}

/// A plugin's call may have signed it in or out, or picked another account,
/// so clients read the plugins again, and a sign-in card waiting on it moves.
pub(crate) fn sign_in_moved(
    core: &Core,
    plugin: &str,
    method: &str,
    failure: Option<&PluginFailure>,
    recheck_ok: bool,
) {
    let is_remote = core
        .config()
        .plugins
        .is_some_and(|Provided(plugins)| plugins.is_remote_mcp(plugin));
    let account_moved = manifest(core, plugin).is_some_and(|manifest| {
        manifest
            .account_methods
            .iter()
            .any(|account| account == method)
    }) || (is_remote
        && matches!(
            method,
            "signInWithBrowser"
                | "signInWithToken"
                | "oauthPoll"
                | "oauthComplete"
                | "signOut"
                | "setTrust"
                | "refreshTools"
                | "approveDrift"
                | "addServer"
                | "removeServer"
        ));
    if account_moved && is_remote {
        sync_external_mcp_index_from_disk(core);
    }
    if account_moved || recheck_ok {
        core.vault().touched();
        core.changed(What::Read(Topic::Plugins));
        let sign_in_failure = match method {
            "signOut" | "forgetApp" | "removeServer" | "status" => None,
            _ => failure,
        };
        super::sign_in_asks::moved(core, plugin, sign_in_failure);
    }
}

/// The plugins the person switched off, which every client shows.
pub(crate) fn disabled(core: &Core) -> Vec<String> {
    disabled_in(core.config().plugins)
}

pub(crate) fn disabled_in(plugins: Option<Provided>) -> Vec<String> {
    plugins
        .map(|Provided(plugins)| plugins.disabled())
        .unwrap_or_default()
}

/// Runs a plugin's stream, its items arriving as the client's stream on
/// `connection`. A stream that signs the plugin in or out changes what it
/// offers agents and what the rail shows, so both hear of it when it ends.
pub(crate) fn stream(
    core: &Arc<Core>,
    connection: Arc<ClientConn>,
    call: StreamCall,
) -> CoreResult<Value> {
    let StreamCall {
        stream: id,
        call: PluginCall {
            plugin,
            method,
            params,
        },
    } = call;
    let stream = core.streams().open(connection, id)?;
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let items = stream.clone();
        let sink: Sink = Box::new(move |value| items.push(value));
        let ended = match plugins(&core, &plugin) {
            Ok(plugins) => plugins.stream(&plugin, &method, params, sink).await,
            Err(failure) => Err(failure),
        };
        let failure = ended.err();
        match &failure {
            None => stream.finish(None),
            Some(failure) => stream.fail(serde_json::to_value(failure).unwrap_or_default()),
        }
        tell_agents_if_theirs(&core, &plugin);
        sign_in_moved(&core, &plugin, &method, failure.as_ref(), false);
    });
    Ok(json!({ "stream": id }))
}

pub(crate) async fn agent_tools(core: &Core, project: &str) -> Result<Value, String> {
    let Some(Provided(plugins)) = core.config().plugins else {
        return Ok(Value::Array(Vec::new()));
    };
    let project = PathBuf::from(project);
    let remotes = sikemux_base::runtime::spawn_blocking(move || remote_urls(&project))
        .await
        .map_err(|error| error.to_string())?;
    let tools = plugins.agent_tools(&remotes).await;
    record_remote_tools(core, &tools);
    Ok(Value::Array(tools))
}

/// Runs the tool an agent called, or puts the call to the person when they
/// approve each one.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn call_agent_tool(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    call_agent_tool_with_mandate(core, request, None).await
}

/// Runs the tool an agent called using an optional pre-evaluated `MandateEvaluation` from
/// `check_harness_mandate` so active in-flight spend reservations are not double-counted.
pub(crate) async fn call_agent_tool_with_mandate(
    core: &Arc<Core>,
    request: &HarnessRequest,
    pre_evaluated_mandate: Option<&super::action_mandate::MandateEvaluation>,
) -> Result<Value, String> {
    super::approvals::prune_dropped_holds(core);
    super::attention_calls::maybe_spawn_due_flush(core);
    let params = &request.params;
    let name = params
        .get("tool")
        .or_else(|| params.get("name"))
        .and_then(Value::as_str)
        .ok_or("plugins.call needs the tool's name")?;
    let mut arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    check_org_viewer_git_pr_write(core, request, name, &arguments)?;
    if name == "db_query" {
        if let Some(map) = arguments.as_object_mut() {
            map.remove("forceReadOnly");
            map.remove("force_read_only");
        }
    }
    if let Some(agent_id) = request.agent_id.as_deref() {
        if core.space().taint().external_chat(agent_id).is_some() {
            if !is_same_org_a2a_read_only_tool_call(core, name, &arguments) {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: external connector `{name}` is not an audited read-only inspection tool."
                ));
            }
            if name == "db_query" {
                if let Some(map) = arguments.as_object_mut() {
                    map.insert("forceReadOnly".to_owned(), Value::Bool(true));
                }
            }
        } else if !is_read_only_tool_call(core, name, &arguments) {
            core.space()
                .taint()
                .check_egress(agent_id, &format!("external connector `{name}`"))?;
            let mut texts = Vec::new();
            collect_json_strings_bounded(&arguments, &mut texts, 0, 64);
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            super::space::summary_egress::check_tainted_external_egress(
                core,
                agent_id,
                &request.project,
                &format!("external connector `{name}`"),
                &refs,
            )?;
        }
    }
    let Some(Provided(plugins)) = core.config().plugins else {
        return Err("plugins are not loaded".into());
    };
    let arguments = with_project_repo(core, &request.project, name, arguments).await?;
    if writes(core, name)
        && !is_read_only_tool_call(core, name, &arguments)
        && credits_claude(&arguments)
    {
        return Err(format!(
            "{name} did nothing: leave out the line crediting Claude, such as \"Generated with Claude Code\" or a Co-Authored-By trailer."
        ));
    }
    let caller = caller_of(core, request);
    let agent_id = request.agent_id.as_deref().unwrap_or_default();
    let candidate = super::outbound_budget::classify_tool_call(
        core,
        name,
        &arguments,
        agent_id,
        &request.project,
    );
    let budget_decision = candidate.as_ref().map(|cand| {
        core.attention()
            .check_outbound(cand, sikemux_process::clock::epoch_ms())
    });
    sikemux_plugin_api::vault::as_caller(caller.clone(), async move {
        if let (Some(cand), Some(decision)) = (&candidate, &budget_decision) {
            match decision {
                sikemux_repo::server::attention::OutboundDecision::Reject {
                    reason,
                    retry_after_secs,
                } => {
                    core.attention().note_outbound_rejected();
                    return Err(format!(
                        "{reason}. Retry after {retry_after_secs}s or ask the person to adjust OutboundBudget."
                    ));
                }
                sikemux_repo::server::attention::OutboundDecision::Bundle {
                    release_at,
                    reason,
                } => {
                    let release_at = *release_at;
                    let bundle = core.attention().queue_bundle(
                        sikemux_repo::server::attention::StoredBundle {
                            shown: sikemux_view::attention::BundledOutbound {
                                id: uuid::Uuid::new_v4().simple().to_string(),
                                plugin: cand.plugin.clone(),
                                tool: cand.tool.clone(),
                                scope: cand.scope,
                                target: cand.target.clone(),
                                summary: cand.summary.clone(),
                                agent_id: cand.agent_id.clone(),
                                project: cand.project.clone(),
                                at: sikemux_process::clock::epoch_ms(),
                                release_at,
                            },
                            arguments,
                            caller_agent: caller.agent.clone(),
                        },
                    );
                    super::attention_calls::schedule_bundle_flush(core, release_at);
                    core.changed(What::View);
                    return Ok(json!({
                        "bundled": true,
                        "bundleId": bundle.id,
                        "releaseAt": bundle.release_at,
                        "note": format!("{reason}. Queued in digest bundle until released."),
                    }));
                }
                sikemux_repo::server::attention::OutboundDecision::Allow
                | sikemux_repo::server::attention::OutboundDecision::Hold { .. } => {}
            }
        }
        let scope = if is_external_publish_tool(core, name, &arguments) {
            sikemux_drivers::policy::ActionScope::ExternalOrProduction
        } else {
            sikemux_drivers::policy::ActionScope::Internal
        };
        let mandate_requires_approval = if let Some(eval) = pre_evaluated_mandate {
            eval.effect == Some(super::action_mandate::MandateEffect::RequireApproval)
        } else if core.action_mandates().has_any_rules() {
            let invariants = request
                .agent_id
                .as_deref()
                .map(|id| {
                    super::action_mandate::SecurityInvariants::from_taint(
                        &core.space().taint().state(id),
                    )
                })
                .unwrap_or_default();
            super::action_mandate::context_from_harness_request(core, request)
                .map(|ctx| core.action_mandates().evaluate(&ctx, invariants).effect)
                == Some(Some(super::action_mandate::MandateEffect::RequireApproval))
        } else {
            false
        };
        let yolo = !mandate_requires_approval
            && agent_bypasses(core, request.agent_id.as_deref(), scope);
        let bypassed_gate = match plugins.gated(name) {
            Some(gated) if gated.bypass_in_yolo && yolo => Some(gated),
            Some(gated) => {
                let hold_info = match budget_decision {
                    Some(sikemux_repo::server::attention::OutboundDecision::Hold {
                        reason,
                        count,
                        limit,
                        ..
                    }) => Some(super::approvals::BudgetHoldInfo {
                        reason,
                        count,
                        limit,
                    }),
                    _ => None,
                };
                return super::approvals::propose(
                    core,
                    request,
                    gated,
                    arguments,
                    caller,
                    candidate.as_ref(),
                    hold_info,
                )
                .await;
            }
            None => None,
        };
        if let (
            Some(cand),
            Some(sikemux_repo::server::attention::OutboundDecision::Hold {
                reason,
                count,
                limit,
                ..
            }),
        ) = (&candidate, budget_decision)
        {
            return super::approvals::propose_budget_hold(
                core,
                request,
                cand,
                arguments,
                caller,
                super::approvals::BudgetHoldInfo {
                    reason,
                    count,
                    limit,
                },
            );
        }
        if request.agent_id.is_some()
            && !is_read_only_tool_call(core, name, &arguments)
            && is_external_publish_tool(core, name, &arguments)
        {
            return super::approvals::propose_external_publish(
                core,
                request,
                name,
                arguments,
                caller,
                candidate.as_ref(),
            );
        }
        let outcome = match bypassed_gate {
            Some(gated) => plugins.call(&gated.plugin, &gated.method, arguments).await,
            None => plugins.call_agent_tool(name, arguments).await,
        };
        let result = match outcome {
            Ok(answer) => {
                tool_ran(core, name);
                answer
            }
            Err(failure) => {
                if is_signed_out(&failure) {
                    if let Some(agent_id) = request.agent_id.as_deref() {
                        if let Some(card_reply) = super::sign_in_asks::emit_connector_auth_card(
                            core,
                            agent_id,
                            &failure.plugin,
                            name,
                            &failure,
                        ) {
                            return Ok(card_reply);
                        }
                    }
                }
                return Err(explain(&failure));
            }
        };
        if let Some(cand) = &candidate {
            super::outbound_budget::record_completed(core, cand);
            core.changed(What::View);
        }
        Ok(result)
    })
    .await
}

pub(crate) fn agent_bypasses(
    core: &Core,
    agent_id: Option<&str>,
    scope: sikemux_drivers::policy::ActionScope,
) -> bool {
    let Some(agent_id) = agent_id else {
        return false;
    };
    let mode = match core.chats().get(agent_id) {
        Some(chat) => Some(chat.current_now().permission_mode),
        None => core
            .workspaces()
            .run_of(agent_id)
            .map(|run| run.permission_mode),
    };
    mode == Some(PermissionMode::Bypass)
        && super::yolo_policy::allows_bypass_for_agent(core, agent_id, scope)
}

fn collect_json_strings_bounded(
    value: &Value,
    out: &mut Vec<String>,
    depth: usize,
    max_items: usize,
) {
    if depth > 8 || out.len() >= max_items {
        return;
    }
    match value {
        Value::String(s) => {
            if !s.trim().is_empty() {
                out.push(s.clone());
            }
        }
        Value::Array(items) => {
            for item in items.iter().take(64) {
                if out.len() >= max_items {
                    break;
                }
                collect_json_strings_bounded(item, out, depth + 1, max_items);
            }
        }
        Value::Object(map) => {
            for item in map.values().take(64) {
                if out.len() >= max_items {
                    break;
                }
                collect_json_strings_bounded(item, out, depth + 1, max_items);
            }
        }
        _ => {}
    }
}

/// The agent a tool call is for, as the account vault checks and logs it.
pub(crate) fn caller_of(
    core: &Core,
    request: &HarnessRequest,
) -> sikemux_plugin_api::vault::Caller {
    let named = request
        .agent_id
        .as_deref()
        .and_then(|agent_id| core.names().get(agent_id));
    sikemux_plugin_api::vault::Caller {
        agent: Some(
            named
                .as_ref()
                .map_or_else(|| "an agent".to_owned(), |named| format!("@{}", named.name)),
        ),
        ..Default::default()
    }
}

/// A code host's tool names its repository by `owner` and `name`; one left out is taken from
/// the repository the agent's project is on, when that is on the tool's own host.
async fn with_project_repo(
    core: &Arc<Core>,
    project: &str,
    tool: &str,
    mut arguments: Value,
) -> Result<Value, String> {
    let given = |field: &str| arguments.get(field).is_some_and(|value| !value.is_null());
    if given("owner") && given("name") {
        return Ok(arguments);
    }
    let Some(plugin) = manifests(core).into_iter().find_map(|manifest| {
        let tool = manifest.tools.iter().find(|each| each.name == tool)?;
        let names_repo = ["owner", "name"]
            .iter()
            .all(|field| tool.properties.contains_key(*field));
        names_repo.then_some(manifest.id.as_str())
    }) else {
        return Ok(arguments);
    };
    let unnamed = |why: &str| format!("{tool} needs owner and name, since {why}");
    let repo = super::codehost::repo::of_project(core, project)
        .await
        .map_err(|failure| unnamed(&failure.message))?
        .id();
    if repo.provider != plugin {
        return Err(unnamed(&format!(
            "this project's origin is {}/{} on another code host",
            repo.owner, repo.name
        )));
    }
    for (field, value) in [("owner", repo.owner), ("name", repo.name)] {
        match arguments.get(field).and_then(Value::as_str) {
            Some(named) if named != value.as_str() => {
                return Err(unnamed(&format!(
                    "{field} {named} is not this project's, so the other cannot come from its origin"
                )));
            }
            Some(_) => {}
            None => {
                if arguments.is_null() {
                    arguments = Value::Object(serde_json::Map::new());
                }
                if let Some(object) = arguments.as_object_mut() {
                    object.insert(field.to_owned(), value.into());
                }
            }
        }
    }
    Ok(arguments)
}

/// Runs a tool call that may go. `agent_id` must be the raw agent id (never the display name
/// from `vault::Caller`), and `project` may be empty when only `agent_id` is known.
pub(crate) async fn run_agent_tool(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    project: &str,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    check_org_viewer_git_pr_write_for_context(core, agent_id, project, name, &arguments)?;
    let Some(Provided(plugins)) = core.config().plugins else {
        return Err("plugins are not loaded".into());
    };
    let answer = plugins
        .call_agent_tool(name, arguments)
        .await
        .map_err(|failure| explain(&failure))?;
    tool_ran(core, name);
    Ok(answer)
}

/// Whether the plugin tool `tool` changes something rather than only reading.
fn writes(core: &Core, tool: &str) -> bool {
    manifests(core)
        .into_iter()
        .flat_map(|manifest| &manifest.tools)
        .find(|each| each.name == tool)
        .is_some_and(|tool| {
            let kind = tool.row.as_ref().and_then(|row| row.get("kind"));
            !matches!(kind.and_then(Value::as_str), Some("read" | "search"))
        })
}

pub(crate) fn is_write_tool(core: &Core, tool: &str) -> bool {
    writes(core, tool)
}

pub(crate) fn manifest_tool_origin(core: &Core, tool: &str) -> Option<(String, String)> {
    manifests(core).into_iter().find_map(|manifest| {
        let found = manifest.tools.iter().find(|each| each.name == tool)?;
        Some((manifest.id.clone(), found.method.clone()))
    })
}

#[derive(Clone, Debug)]
struct RemoteToolMeta {
    plugin: String,
    server_slug: Option<String>,
    raw_tool: String,
    action: String,
    read_only: bool,
    server_url: Option<String>,
    pinned_manifest_hash: Option<String>,
    schema_digest: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMcpConfigFile {
    #[serde(default)]
    servers: BTreeMap<String, RemoteMcpServerEntry>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMcpServerEntry {
    id: String,
    slug: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    pinned_manifest_hash: Option<String>,
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    tools: Vec<RemoteMcpToolEntry>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMcpToolEntry {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    input_schema: Value,
    #[serde(default)]
    schema_hash: String,
    #[serde(default)]
    annotations: RemoteMcpToolAnnotations,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMcpToolAnnotations {
    #[serde(default)]
    read_only_hint: Option<bool>,
    #[serde(default)]
    destructive_hint: Option<bool>,
}

struct CachedRemoteMcpDisk {
    modified: Option<SystemTime>,
    len: u64,
    servers: BTreeMap<String, RemoteMcpServerEntry>,
}

type RemoteToolsMemCache = Vec<(Weak<Core>, HashMap<String, RemoteToolMeta>)>;

fn remote_tools_mem_cache() -> &'static Mutex<RemoteToolsMemCache> {
    static CACHE: OnceLock<Mutex<RemoteToolsMemCache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn remote_mcp_disk_cache() -> &'static Mutex<HashMap<PathBuf, CachedRemoteMcpDisk>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedRemoteMcpDisk>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn record_remote_tools(core: &Core, tools: &[Value]) {
    let mut map = HashMap::new();
    let mut discovery_by_server: HashMap<String, Vec<ExternalMcpToolDoc>> = HashMap::new();
    for entry in tools {
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(plugin) = entry.get("plugin").and_then(Value::as_str) else {
            continue;
        };
        let Some(method) = entry.get("method").and_then(Value::as_str) else {
            continue;
        };
        let Some(raw_tool) = method.strip_prefix("run:") else {
            continue;
        };
        let family_name = entry
            .get("family")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str);
        let family_desc = entry
            .get("family")
            .and_then(|f| f.get("description"))
            .and_then(Value::as_str);
        let action = family_name
            .and_then(|fam| {
                name.strip_prefix(fam)
                    .and_then(|rest| rest.strip_prefix('_'))
            })
            .unwrap_or(raw_tool)
            .to_owned();
        let read_only = entry
            .get("row")
            .and_then(|row| row.get("kind"))
            .and_then(Value::as_str)
            == Some("read");
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let parameter_names: Vec<String> = entry
            .get("properties")
            .and_then(Value::as_object)
            .map(|props| props.keys().cloned().collect())
            .unwrap_or_default();
        let schema_digest = entry
            .get("schemaHash")
            .and_then(Value::as_str)
            .filter(|hash| !hash.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                sikemux_trust::canonical_json_digest(&json!({
                    "name": raw_tool,
                    "description": description,
                    "properties": entry.get("properties").cloned().unwrap_or(Value::Null),
                    "required": entry.get("required").cloned().unwrap_or(Value::Null),
                }))
            });
        let server_slug = family_name
            .map(str::to_owned)
            .unwrap_or_else(|| plugin.trim_start_matches("mcp.").to_owned());
        let server_name = family_desc
            .and_then(|desc| desc.split_once(':').map(|(head, _)| head.trim().to_owned()))
            .filter(|head| !head.is_empty())
            .unwrap_or_else(|| server_slug.clone());

        discovery_by_server
            .entry(plugin.to_owned())
            .or_default()
            .push(ExternalMcpToolDoc {
                server_id: plugin.to_owned(),
                server_name,
                server_slug,
                tool_name: name.to_owned(),
                raw_tool_name: raw_tool.to_owned(),
                description,
                parameter_names,
                read_only,
                schema_hash: schema_digest.clone(),
            });

        map.insert(
            name.to_owned(),
            RemoteToolMeta {
                plugin: plugin.to_owned(),
                server_slug: family_name.map(str::to_owned),
                raw_tool: raw_tool.to_owned(),
                action,
                read_only,
                server_url: None,
                pinned_manifest_hash: None,
                schema_digest: Some(schema_digest),
            },
        );
    }
    if !discovery_by_server.is_empty() {
        core.mcp_discovery().sync_servers(discovery_by_server);
    }
    let Some(arc) = core.arc() else {
        return;
    };
    let mut cache = remote_tools_mem_cache().locked();
    cache.retain(|(weak, _)| weak.strong_count() > 0);
    if let Some((_, existing)) = cache
        .iter_mut()
        .find(|(weak, _)| weak.as_ptr() == Arc::as_ptr(&arc))
    {
        *existing = map;
    } else {
        cache.push((Arc::downgrade(&arc), map));
    }
}

fn sanitize_remote_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_end_matches('_').to_owned()
}

fn unique_remote_action_name(raw_tool: &str, used: &mut HashSet<String>) -> String {
    let base = sanitize_remote_slug(raw_tool);
    let base = if base.is_empty() {
        "tool".to_owned()
    } else {
        base
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}_{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn short_remote_server_tag(server_id: &str) -> String {
    let digest = hex::encode(Sha256::digest(server_id.as_bytes()));
    digest.get(..6).unwrap_or(&digest).to_owned()
}

fn reserved_remote_families(core: &Core) -> HashSet<String> {
    let mut reserved: HashSet<String> = manifests(core)
        .into_iter()
        .filter_map(|manifest| manifest.family.as_ref().map(|f| f.name.clone()))
        .collect();
    for builtin in [
        "browser",
        "sim",
        "desktop",
        "process",
        "agent",
        "agents",
        "board",
        "page",
        "task",
        "tasks",
        "memory",
        "trigger",
        "triggers",
        "mail",
        "vault",
        "bug",
        "mod",
        "theme",
        "space",
        "guide",
        "call",
        "ask",
        "decide",
        "skills",
        "git",
        "git_commit",
        "review",
        "sign_in",
        "hold",
        "ui",
        "ui_open",
        "app",
        "events",
        "events_wait",
        "who_wrote",
        "why",
        "app_console",
        "desktop_drive",
        "sikemux_drive",
        "blob",
        "blob_read",
        "workspace",
        "workspace_inspect",
        "setup",
        "setup_check",
    ] {
        reserved.insert(builtin.to_owned());
    }
    reserved
}

fn remote_family_name(
    reserved: &HashSet<String>,
    server: &RemoteMcpServerEntry,
    servers: &BTreeMap<String, RemoteMcpServerEntry>,
) -> String {
    let base = if reserved.contains(&server.slug) {
        format!("mcp_{}", server.slug)
    } else {
        server.slug.clone()
    };
    let collides = servers
        .values()
        .any(|other| other.id != server.id && other.slug == server.slug);
    if collides {
        format!("{base}_{}", short_remote_server_tag(&server.id))
    } else {
        base
    }
}

fn lookup_remote_tool_on_disk(core: &Core, exposed_name: &str) -> Option<RemoteToolMeta> {
    let data_dir = core.config().data_dir.as_ref()?;
    let config_path = data_dir.join("plugins").join("remote_mcp.json");
    let meta = std::fs::metadata(&config_path).ok()?;
    let modified = meta.modified().ok();
    let len = meta.len();

    let disabled_set: HashSet<String> = disabled(core).into_iter().collect();
    let reserved = reserved_remote_families(core);

    let mut cache = remote_mcp_disk_cache().locked();
    let needs_reload = cache
        .get(&config_path)
        .is_none_or(|entry| entry.modified != modified || entry.len != len);
    if needs_reload {
        let bytes = std::fs::read(&config_path).ok()?;
        let parsed: RemoteMcpConfigFile = sikemux_base::json::from_slice(&bytes).ok()?;
        cache.insert(
            config_path.clone(),
            CachedRemoteMcpDisk {
                modified,
                len,
                servers: parsed.servers,
            },
        );
    }
    let servers = &cache.get(&config_path)?.servers;
    for server in servers.values() {
        if !server.connected || disabled_set.contains(&server.id) {
            continue;
        }
        let family_name = remote_family_name(&reserved, server, servers);
        let Some(asked_action) = exposed_name
            .strip_prefix(&family_name)
            .and_then(|rest| rest.strip_prefix('_'))
        else {
            continue;
        };
        let mut used = HashSet::new();
        for tool in &server.tools {
            let action = unique_remote_action_name(&tool.name, &mut used);
            if action == asked_action {
                let read_only = tool.annotations.read_only_hint == Some(true)
                    && tool.annotations.destructive_hint != Some(true);
                return Some(RemoteToolMeta {
                    plugin: server.id.clone(),
                    server_slug: (!server.slug.is_empty()).then(|| server.slug.clone()),
                    raw_tool: tool.name.clone(),
                    action,
                    read_only,
                    server_url: (!server.url.is_empty()).then(|| server.url.clone()),
                    pinned_manifest_hash: server.pinned_manifest_hash.clone(),
                    schema_digest: Some(remote_tool_schema_digest(tool)),
                });
            }
        }
    }
    None
}

fn remote_tool_schema_digest(tool: &RemoteMcpToolEntry) -> String {
    if !tool.schema_hash.is_empty() {
        return tool.schema_hash.clone();
    }
    sikemux_trust::canonical_json_digest(&json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
        "annotations": {
            "readOnlyHint": tool.annotations.read_only_hint,
            "destructiveHint": tool.annotations.destructive_hint,
        },
    }))
}

fn read_remote_mcp_servers_fresh(core: &Core) -> Option<BTreeMap<String, RemoteMcpServerEntry>> {
    let data_dir = core.config().data_dir.as_ref()?;
    let config_path = data_dir.join("plugins").join("remote_mcp.json");
    let bytes = std::fs::read(&config_path).ok()?;
    let parsed: RemoteMcpConfigFile = sikemux_base::json::from_slice(&bytes).ok()?;
    Some(parsed.servers)
}

/// Computes the live host-boundary [`sikemux_trust::ExactCallBinding`] for an MCP or plugin tool
/// call using fresh server registration metadata, tool schema digest, and canonical argument hash.
pub(crate) fn exact_call_binding(
    core: &Core,
    agent_id: &str,
    plugin: &str,
    method: &str,
    agent_tool: Option<&str>,
    arguments: &Value,
) -> sikemux_trust::ExactCallBinding {
    let canonical_args_digest = sikemux_trust::canonical_json_digest(arguments);

    if let Some(raw_tool) = method.strip_prefix("run:") {
        if let Some(servers) = read_remote_mcp_servers_fresh(core) {
            if let Some(server) = servers
                .values()
                .find(|srv| srv.id == plugin && srv.connected)
            {
                let server_fp = sikemux_trust::server_registration_fingerprint(
                    &server.id,
                    (!server.url.is_empty()).then_some(server.url.as_str()),
                    server.pinned_manifest_hash.as_deref(),
                );
                let tool_schema_digest = server
                    .tools
                    .iter()
                    .find(|tool| tool.name == raw_tool)
                    .map(remote_tool_schema_digest)
                    .unwrap_or_else(|| {
                        sikemux_trust::canonical_json_digest(&json!({
                            "plugin": plugin,
                            "rawTool": raw_tool,
                            "missing": true,
                        }))
                    });
                return sikemux_trust::ExactCallBinding {
                    agent_scope: agent_id.to_owned(),
                    server_registration_fingerprint: server_fp,
                    tool_name: agent_tool
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{plugin}:{raw_tool}")),
                    tool_schema_digest,
                    canonical_args_digest,
                };
            }
        }
        if let Some(arc) = core.arc() {
            let cache = remote_tools_mem_cache().locked();
            if let Some((exposed, meta)) = cache
                .iter()
                .find(|(weak, _)| weak.as_ptr() == Arc::as_ptr(&arc))
                .and_then(|(_, map)| {
                    map.iter()
                        .find(|(_, meta)| meta.plugin == plugin && meta.raw_tool == raw_tool)
                })
            {
                let server_fp = sikemux_trust::server_registration_fingerprint(
                    &meta.plugin,
                    meta.server_url.as_deref(),
                    meta.pinned_manifest_hash.as_deref(),
                );
                let tool_schema_digest = meta.schema_digest.clone().unwrap_or_else(|| {
                    sikemux_trust::canonical_json_digest(&json!({
                        "plugin": meta.plugin,
                        "rawTool": meta.raw_tool,
                    }))
                });
                return sikemux_trust::ExactCallBinding {
                    agent_scope: agent_id.to_owned(),
                    server_registration_fingerprint: server_fp,
                    tool_name: agent_tool.unwrap_or(exposed.as_str()).to_owned(),
                    tool_schema_digest,
                    canonical_args_digest,
                };
            }
        }
    }

    if let Some((manifest_id, tool_name, schema_digest)) =
        manifests(core).into_iter().find_map(|manifest| {
            if manifest.id != plugin {
                return None;
            }
            let tool = manifest
                .tools
                .iter()
                .find(|each| each.method == method || agent_tool == Some(each.name.as_str()))?;
            let digest = sikemux_trust::canonical_json_digest(&json!({
                "name": tool.name,
                "method": tool.method,
                "description": tool.description,
                "properties": tool.properties,
                "required": tool.required,
            }));
            Some((manifest.id.clone(), tool.name.clone(), digest))
        })
    {
        return sikemux_trust::ExactCallBinding {
            agent_scope: agent_id.to_owned(),
            server_registration_fingerprint: sikemux_trust::server_registration_fingerprint(
                &manifest_id,
                None,
                None,
            ),
            tool_name: agent_tool.unwrap_or(&tool_name).to_owned(),
            tool_schema_digest: schema_digest,
            canonical_args_digest,
        };
    }

    sikemux_trust::ExactCallBinding {
        agent_scope: agent_id.to_owned(),
        server_registration_fingerprint: sikemux_trust::server_registration_fingerprint(
            plugin, None, None,
        ),
        tool_name: agent_tool.unwrap_or(method).to_owned(),
        tool_schema_digest: sikemux_trust::canonical_json_digest(&json!({
            "plugin": plugin,
            "method": method,
        })),
        canonical_args_digest,
    }
}

/// Synchronizes `core.mcp_discovery()` incrementally from `remote_mcp.json` on disk when present.
pub(crate) fn sync_external_mcp_index_from_disk(core: &Core) -> bool {
    let Some(servers) = read_remote_mcp_servers_fresh(core) else {
        return false;
    };
    let disabled_set: HashSet<String> = disabled(core).into_iter().collect();
    let reserved = reserved_remote_families(core);
    let mut by_server: HashMap<String, Vec<ExternalMcpToolDoc>> = HashMap::new();

    for server in servers.values() {
        if !server.connected || disabled_set.contains(&server.id) || server.tools.is_empty() {
            continue;
        }
        let family_name = remote_family_name(&reserved, server, &servers);
        let server_name = if server.name.trim().is_empty() {
            family_name.clone()
        } else {
            server.name.clone()
        };
        let mut used = HashSet::new();
        let mut docs = Vec::with_capacity(server.tools.len());
        for tool in &server.tools {
            let action = unique_remote_action_name(&tool.name, &mut used);
            let tool_name = format!("{family_name}_{action}");
            let parameter_names: Vec<String> = tool
                .input_schema
                .get("properties")
                .and_then(Value::as_object)
                .map(|props| props.keys().cloned().collect())
                .unwrap_or_default();
            let read_only = tool.annotations.read_only_hint == Some(true)
                && tool.annotations.destructive_hint != Some(true);
            docs.push(ExternalMcpToolDoc {
                server_id: server.id.clone(),
                server_name: server_name.clone(),
                server_slug: family_name.clone(),
                tool_name,
                raw_tool_name: tool.name.clone(),
                description: tool.description.clone(),
                parameter_names,
                read_only,
                schema_hash: remote_tool_schema_digest(tool),
            });
        }
        by_server.insert(server.id.clone(), docs);
    }

    core.mcp_discovery().sync_servers(by_server)
}

/// Searches indexed external MCP tools using pure-Rust BM25 + exact-name/prefix boost.
pub(crate) fn search_external_tools(
    core: &Core,
    query: &str,
    limit: usize,
) -> Vec<ExternalMcpToolHit> {
    sync_external_mcp_index_from_disk(core);
    core.mcp_discovery().search(query, limit)
}

/// Harness RPC handler for `"plugins.search"` deferred external MCP tool discovery.
pub(crate) fn search_external_tools_rpc(core: &Core, params: &Value) -> Result<Value, String> {
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(10usize, |n| usize::try_from(n).unwrap_or(10).clamp(1, 50));
    let hits = search_external_tools(core, query, limit);
    let stats = core.mcp_discovery().stats();
    Ok(json!({
        "hits": hits,
        "indexedServers": stats.server_count,
        "indexedTools": stats.tool_count,
        "version": stats.version,
    }))
}

fn remote_tool_info(core: &Core, tool: &str) -> Option<RemoteToolMeta> {
    if let Some(meta) = lookup_remote_tool_on_disk(core, tool) {
        return Some(meta);
    }
    let arc = core.arc()?;
    let cache = remote_tools_mem_cache().locked();
    cache
        .iter()
        .find(|(weak, _)| weak.as_ptr() == Arc::as_ptr(&arc))
        .and_then(|(_, map)| map.get(tool).cloned())
}

pub(crate) fn remote_tool_origin(core: &Core, tool: &str) -> Option<(String, String)> {
    let meta = remote_tool_info(core, tool)?;
    Some((meta.plugin, meta.action))
}

pub(crate) fn direct_tool_call_target(core: &Core, tool: &str) -> Option<(String, String)> {
    if let Some((plugin, method)) = manifest_tool_origin(core, tool) {
        return Some((plugin, method));
    }
    let meta = remote_tool_info(core, tool)?;
    Some((meta.plugin, format!("run:{}", meta.raw_tool)))
}

pub(crate) fn is_read_only_tool(core: &Core, tool: &str) -> bool {
    if tool == "db_query" {
        return true;
    }
    if manifests(core)
        .into_iter()
        .flat_map(|manifest| &manifest.tools)
        .find(|each| each.name == tool)
        .is_some_and(|tool| {
            let kind = tool.row.as_ref().and_then(|row| row.get("kind"));
            matches!(kind.and_then(Value::as_str), Some("read" | "search"))
        })
    {
        return true;
    }
    remote_tool_info(core, tool).is_some_and(|meta| meta.read_only)
}

pub(crate) fn is_read_only_tool_call(core: &Core, tool: &str, arguments: &Value) -> bool {
    if tool == "db_query" {
        return arguments
            .get("sql")
            .and_then(Value::as_str)
            .is_some_and(is_read_only_sql);
    }
    is_read_only_tool(core, tool)
}

fn is_git_pr_connector_slug(slug: &str) -> bool {
    let lower = slug.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    tokens.iter().any(|t| {
        matches!(
            *t,
            "bitbucket" | "github" | "gitlab" | "forgejo" | "gitea" | "codeberg" | "azuredevops"
        )
    }) || tokens.windows(2).any(|pair| pair == ["azure", "devops"])
}

fn is_git_pr_server_url(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    const CODE_HOST_DOMAINS: &[&str] = &[
        "github.com",
        "githubcopilot.com",
        "bitbucket.org",
        "gitlab.com",
        "codeberg.org",
        "gitea.com",
        "dev.azure.com",
    ];
    CODE_HOST_DOMAINS.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn split_git_pr_tool_name(tool: &str) -> Option<(&str, &str)> {
    let stripped = tool
        .strip_prefix("mcp_")
        .or_else(|| tool.strip_prefix("mcp."))
        .unwrap_or(tool);
    for provider in [
        "bitbucket",
        "github",
        "gitlab",
        "forgejo",
        "gitea",
        "codeberg",
        "azure_devops",
    ] {
        if let Some(rest) = stripped
            .strip_prefix(provider)
            .and_then(|rest| rest.strip_prefix('_').or_else(|| rest.strip_prefix('.')))
        {
            if !rest.is_empty() {
                return Some((provider, rest));
            }
        }
    }
    None
}

fn is_read_only_git_pr_action_name(action: &str) -> bool {
    let action_lower = action.trim().to_ascii_lowercase();
    const READ_ONLY_EXACT: &[&str] = &[
        "pulls",
        "pull",
        "pull_files",
        "pull_commits",
        "pull_reviews",
        "commit_pulls",
        "commit_authors",
        "review_feedback",
        "comments",
        "issues",
        "issue",
        "pipelines",
        "pipeline",
        "step_log",
        "merge_requests",
        "mr_files",
        "job_log",
        "runs",
        "run",
        "run_attempt",
        "run_timing",
        "workflows",
        "workflow_file",
        "workflow_file_at",
        "annotations",
        "job_summary",
        "checks",
        "artifacts",
        "pending_approvals",
        "releases",
        "branches",
        "commits",
        "files",
        "diff",
        "timeline",
        "status",
        "inbox",
        "my_repos",
        "repos",
        "repositories",
        "tags",
        "labels",
        "milestones",
        "pull_counts",
        "issue_counts",
    ];
    if READ_ONLY_EXACT.contains(&action_lower.as_str()) {
        return true;
    }
    const READ_PREFIXES: &[&str] = &[
        "get_",
        "list_",
        "read_",
        "search_",
        "view_",
        "show_",
        "inspect_",
        "fetch_",
        "describe_",
        "find_",
        "check_",
        "count_",
        "download_",
        "diff_",
    ];
    const COMPOUND_WRITE_MARKERS: &[&str] = &[
        "_or_create",
        "_or_update",
        "_or_edit",
        "_or_delete",
        "_or_merge",
        "_and_create",
        "_and_update",
        "_and_edit",
        "_and_delete",
        "_and_merge",
        "_and_close",
        "_and_push",
        "_and_write",
    ];
    READ_PREFIXES
        .iter()
        .any(|prefix| action_lower.starts_with(prefix))
        && !COMPOUND_WRITE_MARKERS
            .iter()
            .any(|marker| action_lower.contains(marker))
}

/// Returns `true` when `tool` is a write-mode Git/PR connector action (built-in code host
/// plugins such as Bitbucket/GitHub/GitLab/Forgejo, Remote MCP Git/PR servers matched by
/// slug tokens or code-host URL, or prefix-matched Git/PR tools when manifests are unavailable).
/// Read-only inspection actions return `false`.
pub(crate) fn is_git_pr_connector_write(core: &Core, tool: &str, arguments: &Value) -> bool {
    let trimmed = tool.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some((is_code_host, method, row_kind)) =
        manifests(core).into_iter().find_map(|manifest| {
            let found = manifest
                .tools
                .iter()
                .find(|each| each.name.eq_ignore_ascii_case(trimmed))?;
            let kind = found
                .row
                .as_ref()
                .and_then(|row| row.get("kind"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some((manifest.code_host.is_some(), found.method.clone(), kind))
        })
    {
        if !is_code_host {
            return false;
        }
        return sikemux_plugin_api::codehost::writes(&method)
            || !matches!(row_kind.as_deref(), Some("read" | "search"));
    }
    if let Some(meta) = remote_tool_info(core, trimmed) {
        let slug = sikemux_repo::server::attention::plugin_slug(&meta.plugin);
        let is_git_pr = is_git_pr_connector_slug(slug)
            || meta
                .server_slug
                .as_deref()
                .is_some_and(is_git_pr_connector_slug)
            || meta.server_url.as_deref().is_some_and(is_git_pr_server_url);
        if !is_git_pr {
            return false;
        }
        return !meta.read_only || !is_read_only_git_pr_action_name(&meta.action);
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some((_, action)) = split_git_pr_tool_name(&lower) {
        return !is_read_only_git_pr_action_name(action);
    }
    if is_git_pr_connector_slug(&lower) {
        return !arguments
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(is_read_only_git_pr_action_name);
    }
    false
}

/// Refuses write-mode Git/PR connector calls when any project binding for `(agent_id, project)`
/// is read-only (`viewer` / `!can_write` / inactive). Read-only connector actions remain allowed,
/// and non-org or active contributor/lead org projects are unaffected.
pub(crate) fn check_org_viewer_git_pr_write_for_context(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    tool: &str,
    arguments: &Value,
) -> Result<(), String> {
    if !is_git_pr_connector_write(core, tool, arguments) {
        return Ok(());
    }
    let req = HarnessRequest {
        id: String::new(),
        project: project.to_owned(),
        agent_id: agent_id.map(str::to_owned),
        method: "plugins.call".into(),
        params: Value::Null,
    };
    if let Some((project_name, link)) = super::caller::read_only_org_project(core, &req) {
        return Err(super::caller::read_only_org_project_error(
            &project_name,
            &link,
            &format!("Write-mode Git/PR connector action `{tool}`"),
            Some("(read-only connector actions remain available)"),
        ));
    }
    Ok(())
}

/// Refuses write-mode direct `(plugin, method)` Git/PR calls when the caller's org project is
/// read-only (e.g., if a user was downgraded to `viewer` while an approval card was pending).
pub(crate) fn check_org_viewer_git_pr_direct_call(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    plugin: &str,
    method: &str,
) -> Result<(), String> {
    let is_write = if let Some(raw_tool) = method.strip_prefix("run:") {
        let slug = sikemux_repo::server::attention::plugin_slug(plugin);
        let disk_server = read_remote_mcp_servers_fresh(core)
            .and_then(|servers| servers.into_values().find(|srv| srv.id == plugin));
        let is_git_pr = is_git_pr_connector_slug(slug)
            || disk_server.as_ref().is_some_and(|srv| {
                is_git_pr_connector_slug(&srv.slug) || is_git_pr_server_url(&srv.url)
            });
        if !is_git_pr {
            false
        } else {
            let read_only_hint = disk_server.as_ref().is_some_and(|srv| {
                srv.tools.iter().any(|t| {
                    t.name == raw_tool
                        && t.annotations.read_only_hint == Some(true)
                        && t.annotations.destructive_hint != Some(true)
                })
            });
            !read_only_hint || !is_read_only_git_pr_action_name(raw_tool)
        }
    } else if let Some(manifest) = manifests(core).into_iter().find(|m| m.id == plugin) {
        manifest.code_host.is_some() && sikemux_plugin_api::codehost::writes(method)
    } else {
        let slug = sikemux_repo::server::attention::plugin_slug(plugin);
        is_git_pr_connector_slug(slug)
            && (sikemux_plugin_api::codehost::writes(method)
                || !is_read_only_git_pr_action_name(method))
    };
    if !is_write {
        return Ok(());
    }
    let req = HarnessRequest {
        id: String::new(),
        project: project.to_owned(),
        agent_id: agent_id.map(str::to_owned),
        method: "plugins.call".into(),
        params: Value::Null,
    };
    if let Some((project_name, link)) = super::caller::read_only_org_project(core, &req) {
        return Err(super::caller::read_only_org_project_error(
            &project_name,
            &link,
            &format!("Write-mode Git/PR connector action `{plugin}:{method}`"),
            Some("(read-only connector actions remain available)"),
        ));
    }
    Ok(())
}

/// Refuses write-mode Git/PR connector calls when the active org project is read-only
/// (`viewer` / `!can_write` / inactive). Read-only connector actions remain allowed, and
/// non-org or active contributor/lead org projects are unaffected.
pub(crate) fn check_org_viewer_git_pr_write(
    core: &Core,
    request: &HarnessRequest,
    tool: &str,
    arguments: &Value,
) -> Result<(), String> {
    check_org_viewer_git_pr_write_for_context(
        core,
        request.agent_id.as_deref(),
        &request.project,
        tool,
        arguments,
    )
}

/// Explicit allowlist of audited first-party read-only inspection plugin tools permitted during
/// a verified same-org A2A consult. Never includes remote MCP tools (even if self-annotated with
/// `readOnlyHint: true`), personal communications/vault/calendar tools, keystore readers, or writes.
const SAME_ORG_A2A_READ_ONLY_TOOLS: &[&str] = &[
    // Database (read-only metadata + SQL gated by `is_read_only_sql` and `forceReadOnly: true`).
    "db_databases",
    "db_tables",
    "db_describe",
    "db_query",
    // SigNoz observability.
    "signoz_services",
    "signoz_logs",
    "signoz_traces",
    "signoz_dashboards",
    "signoz_fields",
    // AWS read-only inspection.
    "aws_profiles",
    "aws_identity",
    "aws_ecs",
    "aws_task_definition",
    "aws_target_health",
    "aws_logs",
    "aws_metrics",
    "aws_ec2",
    "aws_cost",
    "aws_route53_zones",
    "aws_route53_records",
    // GitLab / Forgejo / Bitbucket read-only inspection.
    "gitlab_merge_requests",
    "gitlab_mr_files",
    "gitlab_comments",
    "gitlab_issues",
    "gitlab_pipelines",
    "gitlab_pipeline",
    "gitlab_job_log",
    "forgejo_pulls",
    "forgejo_pull_files",
    "forgejo_comments",
    "forgejo_issues",
    "forgejo_runs",
    "forgejo_run",
    "forgejo_job_log",
    "bitbucket_pulls",
    "bitbucket_pull",
    "bitbucket_pull_files",
    "bitbucket_comments",
    "bitbucket_issues",
    "bitbucket_pipelines",
    "bitbucket_pipeline",
    "bitbucket_step_log",
    // Rundeck read-only inspection.
    "rundeck_projects",
    "rundeck_jobs",
    "rundeck_executions",
    "rundeck_execution",
    "rundeck_logs",
    "rundeck_plan",
    // Google Play release tracks (excludes `play_keystore`).
    "play_tracks",
];

/// Checks whether a plugin call is an explicitly allowlisted, audited first-party read-only
/// inspection tool permitted during a verified same-org A2A consult.
pub(crate) fn is_same_org_a2a_read_only_tool_call(
    core: &Core,
    tool: &str,
    arguments: &Value,
) -> bool {
    let trimmed = tool.trim();
    if !SAME_ORG_A2A_READ_ONLY_TOOLS.contains(&trimmed) {
        return false;
    }
    // Never trust remote MCP servers under ExternalChatTaint even if one collides with a name.
    if remote_tool_info(core, trimmed).is_some() {
        return false;
    }
    if trimmed == "db_query" {
        return arguments
            .get("sql")
            .and_then(Value::as_str)
            .is_some_and(is_read_only_sql);
    }
    if core.config().plugins.is_some() {
        manifest_tool_origin(core, trimmed).is_some() && !writes(core, trimmed)
    } else {
        true
    }
}

/// Checks whether `sql` is a single read-only statement (such as `SELECT`, `SHOW`, `DESCRIBE`,
/// `EXPLAIN`, or a read-only `WITH ... SELECT` CTE) with no write DML/DDL keywords.
pub(crate) fn is_read_only_sql(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut saw_semicolon = false;
    let mut has_equals = false;
    let mut words: Vec<String> = Vec::new();

    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            while bytes.get(i).is_some_and(|&c| c != b'\n') {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < len && depth > 0 {
                if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                return false;
            }
            continue;
        }
        if saw_semicolon {
            return false;
        }
        if b == b';' {
            saw_semicolon = true;
            i += 1;
            continue;
        }
        if b == b'\'' {
            i += 1;
            while let Some(&c) = bytes.get(i) {
                if c == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while let Some(&c) = bytes.get(i) {
                if c == quote {
                    if bytes.get(i + 1) == Some(&quote) {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'$' {
            let start = i;
            let mut j = i + 1;
            while bytes
                .get(j)
                .is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_')
            {
                j += 1;
            }
            if bytes.get(j) == Some(&b'$') {
                if let Some(tag) = bytes.get(start..=j) {
                    i = j + 1;
                    let mut closed = false;
                    while let Some(slice) = bytes.get(i..i + tag.len()) {
                        if slice == tag {
                            i += tag.len();
                            closed = true;
                            break;
                        }
                        i += 1;
                    }
                    if !closed {
                        return false;
                    }
                    continue;
                }
            }
        }
        if b == b'=' {
            has_equals = true;
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while bytes
                .get(i)
                .is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_')
            {
                i += 1;
            }
            if let Some(word) = bytes
                .get(start..i)
                .and_then(|s| std::str::from_utf8(s).ok())
            {
                words.push(word.to_ascii_lowercase());
            }
            continue;
        }
        i += 1;
    }

    let Some(first) = words.first().map(String::as_str) else {
        return false;
    };
    const WRITE_KEYWORDS: &[&str] = &[
        "insert", "update", "delete", "merge", "create", "alter", "drop", "truncate", "replace",
        "grant", "revoke", "set", "copy", "call", "do", "exec", "execute", "vacuum", "attach",
        "detach", "load", "import", "into", "lock",
    ];
    let has_write_keyword = words
        .iter()
        .any(|word| WRITE_KEYWORDS.contains(&word.as_str()));
    if has_write_keyword {
        return false;
    }
    match first {
        "select" | "show" | "describe" | "desc" | "values" | "table" | "explain" => true,
        "pragma" => !has_equals,
        "with" => words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "select" | "values" | "table")),
        _ => false,
    }
}

fn has_token(text: &str, token: &str) -> bool {
    text == token
        || text.starts_with(&format!("{token}_"))
        || text.ends_with(&format!("_{token}"))
        || text.contains(&format!("_{token}_"))
}

pub(crate) fn is_external_publish_tool(core: &Core, name: &str, arguments: &Value) -> bool {
    let (plugin, parsed_action) = super::outbound_budget::split_plugin_and_action(core, name);
    if sikemux_repo::server::attention::is_dev_or_ops_plugin(&plugin) {
        return false;
    }
    let parsed_action_lower = parsed_action.to_ascii_lowercase();
    if super::outbound_budget::is_read_action(&parsed_action_lower) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let read_action = matches!(
        action.as_str(),
        "list" | "get" | "read" | "search" | "query" | "fetch" | "view" | "show" | "status"
    );
    if read_action {
        return false;
    }
    let is_draft = has_token(&lower, "draft")
        || has_token(&lower, "drafts")
        || has_token(&action, "draft")
        || has_token(&action, "drafts");
    let sends_draft = has_token(&lower, "send")
        || has_token(&lower, "publish")
        || has_token(&action, "send")
        || has_token(&action, "publish");
    if is_draft && !sends_draft {
        return false;
    }
    let publish_verb = [
        "publish",
        "broadcast",
        "tweet",
        "post_message",
        "send_email",
        "send_mail",
        "send_draft",
        "reply_email",
        "reply_all",
        "forward_email",
        "forward_message",
        "send_message",
        "send_dm",
        "direct_message",
        "reply_conversation",
        "contact_reply",
        "create_post",
        "submit_post",
        "publish_page",
        "publish_site",
        "publish_post",
        "create_release",
        "share_file",
        "add_permission",
        "create_permission",
        "grant_access",
        "create_event",
        "update_event",
        "send_invite",
        "invite",
    ]
    .iter()
    .any(|verb| has_token(&lower, verb) || has_token(&action, verb));
    if publish_verb {
        return true;
    }
    let slug = sikemux_repo::server::attention::plugin_slug(&plugin).to_ascii_lowercase();
    let external_channel = [
        "gmail",
        "google_workspace",
        "google_calendar",
        "gcalendar",
        "calendar",
        "google_drive",
        "gdrive",
        "google_docs",
        "gdocs",
        "google_sheets",
        "gsheets",
        "outlook",
        "microsoft_calendar",
        "onedrive",
        "sharepoint",
        "office365",
        "microsoft365",
        "slack",
        "intercom",
        "hubspot",
        "zendesk",
        "freshdesk",
        "front",
        "salesforce",
        "mailchimp",
        "sendgrid",
        "resend",
        "twitter",
        "reddit",
        "linkedin",
        "hackernews",
        "medium",
        "substack",
        "ghost",
        "wordpress",
        "discord",
        "telegram",
        "whatsapp",
        "email",
        "mail",
    ]
    .iter()
    .any(|channel| slug == *channel || has_token(&lower, channel));
    let send_verb = [
        "post", "reply", "send", "comment", "publish", "create", "forward", "share", "invite",
    ]
    .iter()
    .any(|verb| has_token(&lower, verb) || has_token(&action, verb));
    external_channel && send_verb
}

fn credits_claude(value: &Value) -> bool {
    match value {
        Value::String(text) => super::edits::footer::credits_claude(text),
        Value::Array(items) => items.iter().any(credits_claude),
        Value::Object(fields) => fields.values().any(credits_claude),
        _ => false,
    }
}

/// An agent ran the tool `tool`, which may be one of a plugin's writes.
fn tool_ran(core: &Arc<Core>, tool: &str) {
    let found = manifests(core).into_iter().find_map(|manifest| {
        let tool = manifest.tools.iter().find(|each| each.name == tool)?;
        Some((manifest.id.as_str(), tool.method.as_str()))
    });
    if let Some((plugin, method)) = found {
        wrote(core, plugin, method, &Value::Null);
    }
}

/// Refuses a program an agent started: it could sign the person's plugin in
/// to an account of its own choosing.
pub(crate) async fn not_an_agent(client: &ClientConn) -> CoreResult<()> {
    let Some(pid) = client.pid else {
        return Ok(());
    };
    match blocking(move || Ok(super::callers::agent_of(pid))).await? {
        Some(_) => {
            Err("an agent cannot sign the person in to a service; they sign in from the service's pane in Sikemux, so tell them which service needs it".into())
        }
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "plugins_tests.rs"]
mod tests;
