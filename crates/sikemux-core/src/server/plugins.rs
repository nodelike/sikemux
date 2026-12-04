//! The app's built-in plugins. The binary that runs the core provides them, so
//! they run here alone, with the person's own sign-ins: the window reaches them
//! through its calls, agents through their tools, and the board acts on code
//! hosts and trackers while the app is closed. Without them, as in tests, every
//! call says they are missing.

use super::connection::blocking;
use crate::git::remote::remote_urls;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::plugins::{Disabled, PluginCall, StreamCall};
pub use sikemux_calls::plugins::{PluginFailure, PluginOutcome};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::{json, Value};
pub use sikemux_plugin_api::FailureCategory;
use sikemux_plugin_api::SignInStatus;
use sikemux_view::plugins::Listed;

pub use super::plugged::manifest::{AgentTool, CodeHostSpec, Compare, Manifest, ToolFamily};
pub(crate) use super::plugged::{call, explain, manifest, manifests, plugins};
pub use super::plugged::{Answer, Gated, Listing, Plugins, Provided, Sink, StreamEvent};

use crate::cli::protocol::HarnessRequest;

use super::changed::Topic;
use super::connection::ClientConn;
use super::{Core, CoreError, CoreResult};

/// What the plugins set for an agent, terminal or task started in `cwd`,
/// asked of the project that holds it.
pub(crate) fn agent_environment(core: &Core, cwd: &Path) -> BTreeMap<String, String> {
    let Some(Provided(plugins)) = core.config().plugins else {
        return BTreeMap::new();
    };
    let project = super::workspace::project_of(cwd, &core.workspaces().project_paths());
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
}

/// The plugin's browser sign-in as the client's stream, which sends the
/// address to open and ends once the person has signed in.
pub(crate) fn sign_in(
    core: &Arc<Core>,
    connection: Arc<ClientConn>,
    sign_in: SignIn,
) -> CoreResult<Value> {
    stream(
        core,
        connection,
        StreamCall {
            stream: sign_in.stream,
            call: PluginCall {
                plugin: sign_in.plugin,
                method: "signInWithBrowser".into(),
                params: Value::Null,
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
    let account_moved = manifest(core, plugin).is_some_and(|manifest| {
        manifest
            .account_methods
            .iter()
            .any(|account| account == method)
    }) || core.config().plugins.is_some_and(|Provided(plugins)| {
        plugins.is_remote_mcp(plugin)
            && matches!(
                method,
                "signInWithBrowser"
                    | "signInWithToken"
                    | "signOut"
                    | "setTrust"
                    | "refreshTools"
                    | "approveDrift"
                    | "addServer"
                    | "removeServer"
            )
    });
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
    tokio::spawn(async move {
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
    let remotes = tokio::task::spawn_blocking(move || remote_urls(&project))
        .await
        .map_err(|error| error.to_string())?;
    Ok(Value::Array(plugins.agent_tools(&remotes).await))
}

/// Runs the tool an agent called, or puts the call to the person when they
/// approve each one.
pub(crate) async fn call_agent_tool(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let params = &request.params;
    let name = params
        .get("tool")
        .and_then(Value::as_str)
        .ok_or("plugins.call needs the tool's name")?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let Some(Provided(plugins)) = core.config().plugins else {
        return Err("plugins are not loaded".into());
    };
    let arguments = with_project_repo(core, &request.project, name, arguments).await?;
    if writes(core, name) && credits_claude(&arguments) {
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
        if let Some(gated) = plugins.gated(name) {
            let budget_note = match (&candidate, budget_decision) {
                (
                    Some(cand),
                    Some(sikemux_repo::server::attention::OutboundDecision::Hold {
                        reason,
                        count,
                        limit,
                        ..
                    }),
                ) => Some((cand, reason, count, limit)),
                _ => None,
            };
            return super::approvals::propose(core, request, gated, arguments, caller, budget_note)
                .await;
        }
        if let (Some(cand), Some(decision)) = (&candidate, budget_decision) {
            match decision {
                sikemux_repo::server::attention::OutboundDecision::Allow => {}
                sikemux_repo::server::attention::OutboundDecision::Hold {
                    reason,
                    count,
                    limit,
                    ..
                } => {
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
                sikemux_repo::server::attention::OutboundDecision::Bundle {
                    release_at,
                    reason,
                } => {
                    let bundle = core.attention().queue_bundle(
                        sikemux_repo::server::attention::StoredBundle {
                            shown: sikemux_view::attention::BundledOutbound {
                                id: uuid::Uuid::new_v4().simple().to_string(),
                                plugin: cand.plugin.clone(),
                                tool: cand.tool.clone(),
                                scope: cand.scope,
                                target: cand.display_target.clone(),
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
                    core.changed(What::View);
                    return Ok(json!({
                        "bundled": true,
                        "bundleId": bundle.id,
                        "releaseAt": bundle.release_at,
                        "note": format!("{reason}. Queued in digest bundle until released."),
                    }));
                }
                sikemux_repo::server::attention::OutboundDecision::Reject {
                    reason,
                    retry_after_secs,
                } => {
                    core.attention().note_outbound_rejected();
                    return Err(format!(
                        "{reason}. Retry after {retry_after_secs}s or ask the person to adjust OutboundBudget."
                    ));
                }
            }
        }
        if request.agent_id.is_some()
            && !is_read_only_tool(core, name)
            && is_external_publish_tool(name, &arguments)
        {
            return super::approvals::propose_external_publish(
                core, request, name, arguments, caller,
            );
        }
        let result = run_agent_tool(core, name, arguments).await?;
        if let Some(cand) = &candidate {
            super::outbound_budget::record_completed(core, cand);
            core.changed(What::View);
        }
        Ok(result)
    })
    .await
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

/// Runs a tool call that may go.
pub(crate) async fn run_agent_tool(
    core: &Arc<Core>,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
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

pub(crate) fn is_read_only_tool(core: &Core, tool: &str) -> bool {
    manifests(core)
        .into_iter()
        .flat_map(|manifest| &manifest.tools)
        .find(|each| each.name == tool)
        .is_some_and(|tool| {
            let kind = tool.row.as_ref().and_then(|row| row.get("kind"));
            matches!(kind.and_then(Value::as_str), Some("read" | "search"))
        })
}

fn is_external_publish_tool(name: &str, arguments: &Value) -> bool {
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
    let publish_verb = [
        "publish",
        "broadcast",
        "tweet",
        "post_message",
        "send_email",
        "send_mail",
        "reply_email",
        "forward_email",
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
    ]
    .iter()
    .any(|verb| lower.contains(verb) || action.contains(verb));
    if publish_verb {
        return true;
    }
    let external_channel = [
        "gmail",
        "slack",
        "intercom",
        "hubspot",
        "webflow",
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
    .any(|channel| lower.contains(channel));
    let send_verb = ["post", "reply", "send", "comment", "publish", "create"]
        .iter()
        .any(|verb| lower.contains(verb) || action.contains(verb));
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
mod tests {
    use super::*;
    use crate::git::remote::with_real_ssh_host;

    fn failure(category: FailureCategory, status: Option<u16>) -> PluginFailure {
        PluginFailure {
            status,
            ..PluginFailure::new("sikemux.signoz", category, "signoz: not configured")
        }
    }

    #[test]
    fn a_signed_out_plugin_tells_the_agent_who_can_fix_it() {
        for signed_out in [
            failure(FailureCategory::Unconfigured, None),
            failure(FailureCategory::Http, Some(401)),
        ] {
            assert!(explain(&signed_out).contains("Call sign_in"));
        }
        assert_eq!(
            explain(&failure(FailureCategory::BadParams, None)),
            "sikemux.signoz: signoz: not configured"
        );
    }

    #[test]
    fn an_ssh_host_alias_is_replaced_by_the_host_it_stands_for() {
        let resolve = |host: &str| (host == "github-work").then(|| "github.com".to_owned());
        assert_eq!(
            with_real_ssh_host("git@github-work:org/repo.git", resolve),
            "git@github.com:org/repo.git"
        );
        assert_eq!(
            with_real_ssh_host("ssh://git@github-work/org/repo.git", resolve),
            "ssh://git@github.com/org/repo.git"
        );
        for untouched in [
            "git@bitbucket.org:team/repo.git",
            "https://github-work/org/repo.git",
            "/local/path/repo.git",
        ] {
            assert_eq!(with_real_ssh_host(untouched, resolve), untouched);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = sikemux_process::user_environment::command("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdout(sikemux_process::command::Stdio::null())
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn remote_urls_are_read_from_anywhere_inside_the_repository() {
        let repo = tempfile::tempdir().expect("tempdir");
        git(repo.path(), &["init", "--quiet"]);
        git(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:nodelike/sikemux.git",
            ],
        );
        git(
            repo.path(),
            &[
                "remote",
                "add",
                "mirror",
                "https://bitbucket.org/team/sikemux.git",
            ],
        );
        let inside = repo.path().join("src");
        std::fs::create_dir(&inside).expect("subdirectory");

        let mut urls = remote_urls(&inside);
        urls.sort();
        assert_eq!(
            urls,
            [
                "git@github.com:nodelike/sikemux.git",
                "https://bitbucket.org/team/sikemux.git"
            ]
        );
        let outside = tempfile::tempdir().expect("tempdir");
        assert!(remote_urls(outside.path()).is_empty());
    }

    #[test]
    fn a_folder_of_repositories_has_the_remotes_of_the_repositories_in_it() {
        let folder = tempfile::tempdir().expect("tempdir");
        for (name, url) in [
            ("api", "https://bitbucket.org/team/api.git"),
            ("web", "https://bitbucket.org/team/web.git"),
        ] {
            let repo = folder.path().join(name);
            std::fs::create_dir(&repo).expect("repository folder");
            git(&repo, &["init", "--quiet"]);
            git(&repo, &["remote", "add", "origin", url]);
        }
        std::fs::create_dir(folder.path().join("notes")).expect("plain folder");

        assert_eq!(
            remote_urls(folder.path()),
            [
                "https://bitbucket.org/team/api.git",
                "https://bitbucket.org/team/web.git"
            ]
        );
    }
}
