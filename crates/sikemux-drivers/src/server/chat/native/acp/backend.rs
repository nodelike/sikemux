use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, EnvVariable, InitializeResponse, LoadSessionRequest,
    McpServer, Meta, NewSessionRequest, PromptRequest, ResumeSessionRequest,
    SetSessionConfigOptionRequest, SetSessionModeRequest, AGENT_METHOD_NAMES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_process::vars;
use sikemux_view::chat::StopReason;

use crate::acp::failure::{session_gone, sounds_offline};
use crate::acp::pickers;
use crate::acp::{air, native, permission_mode_id};
use crate::agent_accounts::antigravity as accounts;
use crate::agent_catalog::ChatDriver;
use crate::launch::PermissionMode;
use crate::server::chat::prompt::prompt_blocks;
use sikemux_wire::protocol::ChatLaunch;

use super::super::super::{states, Respond};
use super::super::antigravity;
use super::super::pending::{Purpose, STOPPED_BEFORE_ANSWERING};
use super::super::process::{self, Lines, Process, Reading, Released, Writer};
use super::super::rpc::{Rpc, RpcState, Sent, ANSWER_WAIT};
use super::super::servers;
use super::super::session::{Backend, Opened, Prompt, Sink, Steered};
use super::helpers::{
    account_of, antigravity_compact_focus, compact_word, describe, initialize, is_antigravity,
    on_free_models, params, server_names, set, spawn, with_pictures, Refused, IDLE_COMPACT_WAIT,
};
use super::prefix_diff::PrefixFingerprint;
use super::prompt::{Driver, PromptTarget};
use super::turns::{reconcile_adopted_turns, Turns};
use super::Asked;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Kept {
    pub(super) session_id: String,
    pub(super) setup: Value,
    pub(super) steering: bool,
    pub(super) embedded_context: bool,
    pub(super) images: bool,
    pub(super) can_load: bool,
    /// True when models are picked via `session/set_model` rather than `configOptions`.
    pub(super) model_outside_config: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) brief: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tools_token: Option<String>,
}

struct TokenGuard {
    agent_id: String,
    token: Option<String>,
}

impl TokenGuard {
    fn issue(agent_id: &str) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            token: crate::server::callers::issue_tools_token(agent_id),
        }
    }

    fn armed(agent_id: &str, token: Option<String>) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            token,
        }
    }

    fn as_deref(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn disarm(mut self) -> Option<String> {
        self.token.take()
    }

    fn revoke(&mut self) {
        if let Some(token) = self.token.take() {
            crate::server::callers::revoke_tools_token(&self.agent_id, &token);
        }
    }
}

impl Drop for TokenGuard {
    fn drop(&mut self) {
        self.revoke();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AcpState {
    pub(super) rpc: RpcState,
    pub(super) turns: Turns,
    #[serde(default)]
    pub(super) gateway_calls: Vec<(String, String, Option<Value>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) launched_permission_mode: Option<PermissionMode>,
    #[serde(flatten)]
    pub(super) kept: Kept,
}

#[derive(Clone, Copy)]
pub(super) enum Reopens {
    Load,
    Resume,
    No,
}

enum Steering {
    Done(Steered),
    Answering(Sent),
}

pub(super) enum BeginError {
    McpPreloadFailed,
    SignIn(String),
    Other(String),
}

impl From<String> for BeginError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

pub(super) async fn begin_with_retries<T, F, Fut>(
    agent_id: &str,
    mcp_backoff: std::time::Duration,
    auth_backoffs: &[std::time::Duration],
    mut on_needs_sign_in: impl FnMut(),
    mut attempt: F,
) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, BeginError>>,
{
    let mut mcp_retries = 0usize;
    let mut auth_retries = 0usize;
    loop {
        match attempt().await {
            Ok(started) => return Ok(started),
            Err(BeginError::McpPreloadFailed) if mcp_retries == 0 => {
                mcp_retries += 1;
                eprintln!(
                    "sikemux core: Antigravity failed to preload {} for {}; retrying once",
                    crate::launch::tools::TOOLS_SERVER,
                    agent_id
                );
                if !mcp_backoff.is_zero() {
                    tokio::time::sleep(mcp_backoff).await;
                }
            }
            Err(BeginError::McpPreloadFailed) => {
                return Err(antigravity::MCP_PRELOAD_FAILED_ERROR.to_owned());
            }
            Err(BeginError::SignIn(said)) => {
                if let Some(&wait) = auth_backoffs.get(auth_retries) {
                    auth_retries += 1;
                    eprintln!(
                        "sikemux core: Antigravity returned transient sign-in error for {} during start (attempt {}/{}): {}; retrying",
                        agent_id,
                        auth_retries,
                        auth_backoffs.len(),
                        said
                    );
                    if !wait.is_zero() {
                        tokio::time::sleep(wait).await;
                    }
                    continue;
                }
                if !sounds_offline(&said) {
                    on_needs_sign_in();
                }
                return Err(said);
            }
            Err(BeginError::Other(error)) => return Err(error),
        }
    }
}

pub struct Acp {
    process: Process,
    driver: Driver,
    reading: Reading<Driver>,
    launch: ChatLaunch,
    /// Permission mode whose startup flags the live child process was launched with.
    launched_permission_mode: PermissionMode,
    kept: Kept,
    /// Revokes the per-session tools capability token whenever `Acp` stops or is
    /// dropped on abort/halt; disarmed only after upgrade handover succeeds.
    tools_token: TokenGuard,
    mcp_ready_after: Option<tokio::time::Instant>,
}

impl Acp {
    async fn begin(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let sign_in_sink = sink.clone();
        begin_with_retries(
            &launch.agent_id,
            antigravity::MCP_RETRY_BACKOFF,
            &antigravity::AUTH_RETRY_BACKOFFS,
            move || sign_in_sink.needs_sign_in(Vec::new()),
            || Self::begin_once(launch, brief, sink.clone()),
        )
        .await
    }

    async fn begin_once(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), BeginError> {
        let account = account_of(launch).inspect_err(|_| sink.needs_sign_in(Vec::new()))?;
        let servers = server_names(launch);
        let offers_tools = servers
            .iter()
            .any(|server| server == crate::launch::tools::TOOLS_SERVER);
        if is_antigravity(launch) && offers_tools {
            accounts::remove_stale_mcp_instructions(
                account.as_ref(),
                crate::launch::tools::TOOLS_SERVER,
            );
        }
        let startup_log = (is_antigravity(launch) && account.is_none() && offers_tools)
            .then(accounts::StartupLog::new);
        let (process, writer, lines) = spawn(launch, account.as_ref(), startup_log.as_ref())?;
        let driver = Driver {
            rpc: Rpc::new(writer, true),
            sink,
            turns: Arc::default(),
            servers,
            compact: compact_word(launch),
            free_models: on_free_models(launch),
            antigravity: is_antigravity(launch),
            account_config: crate::launch::named_account("antigravity", &launch.env)
                .map(str::to_owned),
            subagents: Default::default(),
            gateway_calls: Arc::default(),
            asked_questions: Arc::default(),
        };
        let (reading, _) = Reading::start(driver.clone(), lines);
        let failed = |error: String| process.start_error(error);

        let initialized = tokio::select! {
            biased;
            result = driver.call(
                AGENT_METHOD_NAMES.initialize,
                initialize(driver.antigravity),
                Some(ANSWER_WAIT),
            ) => match result {
                Err(error)
                    if driver.rpc.is_closed() && error.contains(STOPPED_BEFORE_ANSWERING) =>
                {
                    Err(process.exit_or(error).await)
                }
                other => other,
            },
            ended = process.exited() => Err(ended),
        }
        .map_err(failed)?;
        let sign_in = match crate::agent_catalog::agent(&launch.provider) {
            Some(entry) if account.is_none() => {
                let args = match entry.chat {
                    Some(ChatDriver::Acp { args, .. }) => args,
                    _ => &[],
                };
                crate::acp::sign_in::methods(&initialized, entry.command, args)
            }
            _ => Vec::new(),
        };
        let key_sign_in = crate::agent_catalog::AgentKind::from_name(&launch.provider)
            .filter(|_| account.is_none())
            .and_then(|agent| agent.ops().key_sign_in(&launch.env));
        let signs_in = !sign_in.is_empty() || account.is_some();
        let initialized: InitializeResponse =
            serde_json::from_value(initialized).map_err(|error| failed(error.to_string()))?;
        if let Some(agent) = &initialized.agent_info {
            driver.sink.cli_version(&agent.version);
        }
        let mut capabilities = params(&initialized.agent_capabilities)?;
        let steering = driver.antigravity || air::steering_supported(&params(&initialized.meta)?);
        set(&mut capabilities, "steering", json!(steering));
        set(&mut capabilities, "signInMethods", json!(sign_in));
        let reopens = if initialized.agent_capabilities.load_session {
            Reopens::Load
        } else if initialized
            .agent_capabilities
            .session_capabilities
            .resume
            .is_some()
        {
            Reopens::Resume
        } else {
            Reopens::No
        };

        let opening = async {
            match Self::open(&driver, launch, brief, reopens).await {
                Err(Refused::SignIn(_)) if key_sign_in.is_some() => {
                    let method = json!({ "methodId": key_sign_in });
                    driver
                        .call(AGENT_METHOD_NAMES.authenticate, method, Some(ANSWER_WAIT))
                        .await
                        .map_err(Refused::Other)?;
                    Self::open(&driver, launch, brief, reopens).await
                }
                opened => opened,
            }
        };
        let opened = tokio::select! {
            biased;
            result = opening => match result {
                Err(Refused::Other(error))
                    if driver.rpc.is_closed() && error.contains(STOPPED_BEFORE_ANSWERING) =>
                {
                    Err(Refused::Other(process.exit_or(error).await))
                }
                other => other,
            },
            ended = process.exited() => Err(Refused::Other(ended)),
        };
        let (session_id, setup, tools_token) = match opened {
            Ok(opened) => opened,
            Err(Refused::SignIn(said)) if signs_in => {
                // On wake or server restart, an already-authenticated Antigravity session can
                // hit transient ACP -32000 while OAuth refresh settles. Restart agy and retry
                // before surfacing a permanent sign-in failure.
                let retry_transient = driver.antigravity
                    && (account.is_some()
                        || launch.resume_id.is_some()
                        || driver.sink.reloading()
                        || driver.sink.has_answered());
                if retry_transient {
                    process.stop().await;
                    return Err(BeginError::SignIn(said));
                }
                if !sounds_offline(&said) {
                    driver.sink.needs_sign_in(sign_in);
                }
                return Err(BeginError::Other(said));
            }
            Err(Refused::SignIn(error) | Refused::Other(error)) => {
                return Err(BeginError::Other(failed(error)));
            }
        };
        let tools_token = TokenGuard::armed(&launch.agent_id, tools_token);
        let opened_at = tokio::time::Instant::now();
        let embedded_context = initialized
            .agent_capabilities
            .prompt_capabilities
            .embedded_context;
        let images = initialized.agent_capabilities.prompt_capabilities.image;
        {
            let mut turns = driver.turns.locked();
            turns.session_id = session_id.clone();
            turns.embedded_context = embedded_context;
            turns.images = images;
            if driver.antigravity {
                turns.context_window = crate::server::chat::cap::effective_window(
                    "antigravity",
                    launch.model.as_deref(),
                );
            }
        }
        if let Some(account) = &account {
            if !account.confirmed().await {
                return Err(BeginError::Other(accounts::WRONG_STORE.to_owned()));
            }
        }
        let preload_failed = driver.antigravity
            && offers_tools
            && account.as_ref().map_or_else(
                || {
                    startup_log
                        .as_ref()
                        .is_some_and(accounts::StartupLog::mcp_preload_failed)
                },
                accounts::OnAccount::mcp_preload_failed,
            );
        if preload_failed {
            process.stop().await;
            return Err(BeginError::McpPreloadFailed);
        }
        driver.sink.loaded();
        if driver.antigravity
            && launch
                .resume_id
                .as_ref()
                .is_some_and(|id| *id != session_id)
            && driver.sink.account_moved()
        {
            let detail = if driver.sink.has_answered() {
                "Antigravity could not open the conversation on this account, so Sikemux carried your rules, decisions, and recent exchanges into a fresh session."
            } else {
                "Antigravity could not open the conversation on this account, so it started a fresh session."
            };
            driver.sink.update(
                &session_id,
                sikemux_fold::update::notice(
                    "warning",
                    "This chat starts fresh on this account",
                    Some(detail),
                ),
            );
        }

        let mut acp = Self {
            process,
            driver,
            reading,
            launch: launch.clone(),
            launched_permission_mode: launch.permission_mode,
            kept: Kept {
                session_id,
                model_outside_config: native::models_outside_config(&setup),
                setup: native::with_model_config(setup),
                steering,
                embedded_context,
                images,
                can_load: !matches!(reopens, Reopens::No),
                brief: brief.map(str::to_owned),
                tools_token: None,
            },
            tools_token,
            mcp_ready_after: (is_antigravity(launch) && offers_tools)
                .then(|| opened_at + antigravity::MCP_SETTLE),
        };

        if let Some(mode_id) = permission_mode_id(
            &acp.launch.provider,
            launch.permission_mode,
            &acp.kept.setup,
        )? {
            acp.set_mode(mode_id).await?;
        } else {
            acp.apply_approval_option(launch.permission_mode).await?;
        }
        acp.apply_saved_choices(launch.model.as_deref(), launch.effort.as_deref())
            .await;
        if acp.driver.antigravity {
            acp.driver.turns.locked().model_catalog_empty =
                !pickers::offers_any(&acp.kept.setup, "model");
        }

        let opened = Opened {
            session_id: acp.kept.session_id.clone(),
            capabilities,
            setup: acp.kept.setup.clone(),
        };
        Ok((acp, opened))
    }

    fn needs_antigravity_relaunch(&self) -> bool {
        self.driver.antigravity
            && antigravity::launch_args(self.launch.permission_mode)
                != antigravity::launch_args(self.launched_permission_mode)
    }

    /// Relaunches agy on the same session because its approval mode is a startup flag.
    async fn relaunch(&mut self, mode: PermissionMode) -> Result<(), String> {
        let mut launch = self.launch.clone();
        launch.resume_id = Some(self.kept.session_id.clone());
        launch.permission_mode = mode;
        launch.model = pickers::current_choice(&self.kept.setup, "model").or(launch.model);
        launch.effort = pickers::effort_config_id(&self.kept.setup)
            .and_then(|id| pickers::current_choice(&self.kept.setup, id))
            .or(launch.effort);
        self.process.stop().await;
        self.tools_token.revoke();
        self.driver.sink.hush();
        let (prev_baseline, prev_turns) = {
            let turns = self.driver.turns.locked();
            (turns.prefix_baseline.clone(), turns.completed_prompt_turns)
        };
        let brief = self.kept.brief.clone();
        let reopened = match Self::begin(&launch, brief.as_deref(), self.driver.sink.clone()).await
        {
            Ok((reopened, _)) => reopened,
            Err(error) => {
                // Restore sink delivery so any session-end notice reaches subscribers cleanly.
                self.driver.sink.loaded();
                return Err(error);
            }
        };
        if prev_baseline.is_some() || prev_turns > 0 {
            let mut turns = reopened.driver.turns.locked();
            if let Some(baseline) = prev_baseline {
                turns.prefix_baseline = Some(baseline);
            }
            turns.completed_prompt_turns = prev_turns;
        }
        *self = reopened;
        Ok(())
    }

    pub(super) fn antigravity_system_prompt(
        tools: Option<&str>,
        extras: &[&str],
        brief: Option<&str>,
    ) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(tools) = tools.filter(|text| !text.trim().is_empty()) {
            parts.push(tools);
        }
        for extra in extras {
            if !extra.trim().is_empty() {
                parts.push(extra);
            }
        }
        if let Some(brief) = brief.filter(|text| !text.trim().is_empty()) {
            parts.push(brief);
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    pub(super) fn session_meta(
        driver: &Driver,
        launch: &ChatLaunch,
        servers: &[McpServer],
        brief: Option<&str>,
    ) -> Option<Meta> {
        let mut meta = native::session_meta(&launch.provider);
        if driver.antigravity {
            let offers = servers::offers_sikemux_tools(servers);
            let tools = offers.then(|| driver.sink.tool_instructions()).flatten();
            let mut labeled_extras: Vec<(&str, &str)> = Vec::new();
            if offers {
                if driver.sink.gifs_enabled() {
                    labeled_extras.push(("personality", crate::server::gestures::PERSONALITY));
                }
                labeled_extras.push(("antigravity_collisions", antigravity::COLLISIONS));
            }
            let extras: Vec<&str> = labeled_extras.iter().map(|(_, text)| *text).collect();
            let mut ag = serde_json::Map::new();
            if let Some(append) = Self::antigravity_system_prompt(tools, &extras, brief) {
                ag.insert("systemPrompt".into(), json!({ "append": append }));
                let fp = PrefixFingerprint::from_antigravity_parts(tools, &labeled_extras, brief);
                let mut turns = driver.turns.locked();
                if turns.prefix_baseline.is_none() {
                    turns.prefix_baseline = fp.clone();
                }
                turns.prefix_current = fp;
            }
            if !ag.is_empty() {
                meta.get_or_insert_with(Meta::new)
                    .insert("antigravity".into(), Value::Object(ag));
            }
        }
        meta
    }

    async fn open_new(
        driver: &Driver,
        launch: &ChatLaunch,
        brief: Option<&str>,
        servers: Vec<McpServer>,
    ) -> Result<(String, Value), Refused> {
        let meta = Self::session_meta(driver, launch, &servers, brief);
        let request = NewSessionRequest::new(&launch.cwd)
            .mcp_servers(servers)
            .meta(meta);
        let setup = driver
            .rpc
            .start(AGENT_METHOD_NAMES.session_new, params(request)?)
            .map_err(|error| describe(&error))?
            .answer(Some(ANSWER_WAIT))
            .await
            .map_err(|error| Refused::of(&error))?;
        let session_id = setup
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or("The agent opened a session without an id")?
            .to_owned();
        Ok((session_id, setup))
    }

    pub(super) fn session_mcp_servers(
        launch: &ChatLaunch,
        tools_token: Option<&str>,
    ) -> Vec<McpServer> {
        let mut servers = servers::tool_servers(launch);
        let project = launch
            .env
            .get(vars::PROJECT)
            .cloned()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| launch.cwd.to_string_lossy().into_owned());
        let config_dir = launch
            .env
            .get(vars::CONFIG_DIR)
            .cloned()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var(vars::CONFIG_DIR)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            });
        for server in &mut servers {
            let McpServer::Stdio(stdio) = server else {
                continue;
            };
            if stdio.name != crate::launch::tools::TOOLS_SERVER {
                continue;
            }
            upsert_env(&mut stdio.env, vars::TOOLS_AGENT_ID, &launch.agent_id);
            upsert_env(&mut stdio.env, vars::AGENT_ID, &launch.agent_id);
            if let Some(endpoint) = launch.env.get(vars::CLI_ENDPOINT) {
                upsert_env(&mut stdio.env, vars::CLI_ENDPOINT, endpoint);
            }
            if let Some(git) = launch.env.get(vars::PROJECT_GIT) {
                upsert_env(&mut stdio.env, vars::PROJECT_GIT, git);
            }
            upsert_env(&mut stdio.env, vars::PROJECT, &project);
            if let Some(config_dir) = config_dir.as_deref() {
                upsert_env(&mut stdio.env, vars::CONFIG_DIR, config_dir);
            }
            if let Some(token) = tools_token {
                upsert_env(&mut stdio.env, vars::TOOLS_TOKEN, token);
            }
        }
        servers
    }

    pub(super) async fn open(
        driver: &Driver,
        launch: &ChatLaunch,
        brief: Option<&str>,
        reopens: Reopens,
    ) -> Result<(String, Value, Option<String>), Refused> {
        let offers_tools = servers::offers_sikemux_tools(&servers::tool_servers(launch));
        let token_guard = if offers_tools && !launch.agent_id.is_empty() {
            TokenGuard::issue(&launch.agent_id)
        } else {
            TokenGuard::armed(&launch.agent_id, None)
        };
        let servers = Self::session_mcp_servers(launch, token_guard.as_deref());
        let opened = match launch.resume_id.clone() {
            None => Self::open_new(driver, launch, brief, servers).await,
            Some(existing) => {
                let meta = Self::session_meta(driver, launch, &servers, brief);
                let (method, request) = match reopens {
                    Reopens::Load => (
                        AGENT_METHOD_NAMES.session_load,
                        params(
                            LoadSessionRequest::new(existing.clone(), &launch.cwd)
                                .mcp_servers(servers.clone())
                                .meta(meta),
                        )?,
                    ),
                    Reopens::Resume => {
                        driver.sink.hush();
                        (
                            AGENT_METHOD_NAMES.session_resume,
                            params(
                                ResumeSessionRequest::new(existing.clone(), &launch.cwd)
                                    .mcp_servers(servers.clone())
                                    .meta(meta),
                            )?,
                        )
                    }
                    Reopens::No => return Err("This agent cannot load existing sessions".into()),
                };
                let loaded = driver
                    .rpc
                    .start(method, request)
                    .map_err(|error| describe(&error))?
                    .answer(Some(ANSWER_WAIT))
                    .await;
                match loaded {
                    Ok(setup) => Ok((existing, setup)),
                    // Fall back to a new session when all prior turns failed and nothing was saved.
                    Err(_) if driver.sink.reloading() && !driver.sink.has_answered() => {
                        Self::open_new(driver, launch, brief, servers).await
                    }
                    Err(error) => match Refused::of(&error) {
                        Refused::Other(said) | Refused::SignIn(said) if session_gone(&said) => {
                            Self::open_new(driver, launch, brief, servers).await
                        }
                        Refused::Other(said) | Refused::SignIn(said)
                            if driver.antigravity
                                && driver.sink.account_moved()
                                && !sounds_offline(&said) =>
                        {
                            Self::open_new(driver, launch, brief, servers).await
                        }
                        refused => Err(refused),
                    },
                }
            }
        };
        let (session_id, setup) = opened?;
        Ok((session_id, setup, token_guard.disarm()))
    }

    async fn set_model(&mut self, model: &str) -> Result<(), String> {
        self.driver
            .call(
                native::SetSessionModel::METHOD,
                native::SetSessionModel {
                    session_id: self.kept.session_id.clone(),
                    model_id: model.to_owned(),
                },
                Some(ANSWER_WAIT),
            )
            .await?;
        native::select_model(&mut self.kept.setup, model);
        Ok(())
    }

    async fn set_option(&mut self, config_id: &str, value: &str) -> Result<(), String> {
        let answer = self
            .driver
            .call(
                AGENT_METHOD_NAMES.session_set_config_option,
                SetSessionConfigOptionRequest::new(
                    self.kept.session_id.clone(),
                    config_id.to_owned(),
                    value,
                ),
                Some(ANSWER_WAIT),
            )
            .await?;
        if let Some(options) = answer.get("configOptions") {
            set(&mut self.kept.setup, "configOptions", options.clone());
        }
        Ok(())
    }

    /// Applies saved model and effort when still offered; for Antigravity, re-resolves stale or
    /// retired model keys against the live offered catalog instead of leaving the session wedged.
    async fn apply_saved_choices(&mut self, model: Option<&str>, effort: Option<&str>) {
        let chosen_model = if self.driver.antigravity {
            resolve_antigravity_model(&self.kept.setup, model)
        } else {
            model
                .filter(|model| pickers::offers(&self.kept.setup, "model", model))
                .map(str::to_owned)
        };
        if let Some(model) = chosen_model {
            let applied = if self.kept.model_outside_config {
                self.set_model(&model).await
            } else {
                self.set_option("model", &model).await
            };
            if let Err(error) = applied {
                eprintln!("The agent did not take the saved model {model}: {error}");
            }
        }
        let Some(effort) = effort else {
            return;
        };
        let Some(config_id) = pickers::effort_config_id(&self.kept.setup)
            .filter(|id| pickers::offers(&self.kept.setup, id, effort))
            .map(str::to_owned)
        else {
            return;
        };
        if let Err(error) = self.set_option(&config_id, effort).await {
            eprintln!("The agent did not take the saved effort {effort}: {error}");
        }
    }

    fn prompt_into_turn(&self, prompt: Prompt) -> Result<Steered, String> {
        self.driver.steer_into_turn(
            &self.kept.session_id,
            self.kept.embedded_context,
            self.kept.images,
            prompt,
        )
    }

    /// Writes a steer immediately so any following cancel stays ordered after it.
    fn send_steer(&self, prompt: Prompt) -> Result<Sent, String> {
        if !self.kept.steering {
            return Err("this agent cannot take a message mid-turn".to_owned());
        }
        let purpose = Purpose::Steer {
            text: prompt.text.clone(),
            paths: prompt.paths.clone(),
            person: !prompt.letter,
        };
        let blocks = prompt_blocks(
            prompt.text,
            prompt.paths,
            prompt.context,
            self.kept.embedded_context,
        )?;
        let blocks = with_pictures(blocks, self.kept.images);
        let steer = air::Steer::new(self.kept.session_id.clone(), blocks);
        self.driver
            .rpc
            .start_for(air::Steer::METHOD, params(steer)?, Some(purpose))
            .map_err(|error| describe(&error))
    }

    async fn set_mode(&self, mode_id: &str) -> Result<(), String> {
        self.driver
            .call(
                AGENT_METHOD_NAMES.session_set_mode,
                SetSessionModeRequest::new(self.kept.session_id.clone(), mode_id.to_owned()),
                Some(ANSWER_WAIT),
            )
            .await
            .map(drop)
    }

    async fn apply_approval_option(&mut self, mode: PermissionMode) -> Result<(), String> {
        let target = match mode {
            PermissionMode::Bypass => "full",
            PermissionMode::WorkspaceWrite | PermissionMode::Auto => "review",
        };
        if pickers::offers(&self.kept.setup, "approvals", target) {
            self.set_option("approvals", target).await?;
        }
        Ok(())
    }
}

impl Backend for Acp {
    type Reply = Asked;

    fn supports_instructions(launch: &ChatLaunch) -> bool {
        is_antigravity(launch)
    }

    fn supports_compact(&self) -> bool {
        self.driver.antigravity && self.driver.turns.locked().native_compact
    }

    async fn start(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        Self::begin(launch, brief, sink).await
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        if self.needs_antigravity_relaunch() {
            self.relaunch(self.launch.permission_mode).await?;
        }
        self.driver.begin_prompt(
            turn,
            PromptTarget {
                session_id: self.kept.session_id.clone(),
                embedded_context: self.kept.embedded_context,
                images: self.kept.images,
                ready_at: self.mcp_ready_after.take(),
                compact_wait: IDLE_COMPACT_WAIT,
            },
            prompt,
        )
    }

    async fn compact(&mut self) -> Result<(), String> {
        if !self.driver.antigravity {
            return Err("this agent cannot compact quietly".to_owned());
        }
        {
            let turns = self.driver.turns.locked();
            if !turns.native_compact {
                return Err("this Antigravity version does not advertise /compact".to_owned());
            }
            if turns.unanswered > 0 || turns.unprompted {
                return Err("the chat is working".to_owned());
            }
            if turns.compacting {
                return Ok(());
            }
        }
        if self.needs_antigravity_relaunch() {
            self.relaunch(self.launch.permission_mode).await?;
        }
        {
            let mut turns = self.driver.turns.locked();
            if !turns.native_compact {
                return Err("this Antigravity version does not advertise /compact".to_owned());
            }
            if turns.unanswered > 0 || turns.unprompted {
                return Err("the chat is working".to_owned());
            }
            if turns.compacting {
                return Ok(());
            }
            turns.clear_post_compact_drain();
            turns.compacting = true;
            turns.compact_acted = false;
        }
        let focus = antigravity_compact_focus(&self.driver.sink.keep_list());
        let text = format!("/{} {focus}", self.driver.compact);
        let request =
            PromptRequest::new(self.kept.session_id.clone(), vec![ContentBlock::from(text)]);
        self.driver
            .rpc
            .send_for(
                AGENT_METHOD_NAMES.session_prompt,
                params(request)?,
                Purpose::Compact(0),
            )
            .inspect_err(|_| {
                let mut turns = self.driver.turns.locked();
                turns.compacting = false;
                turns.compact_acted = false;
                turns.compact_done.notify_waiters();
            })
    }

    fn steer(
        &mut self,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        let steering = if self.driver.antigravity {
            self.prompt_into_turn(prompt).map(Steering::Done)
        } else {
            self.send_steer(prompt).map(Steering::Answering)
        };
        async move {
            let sent = match steering? {
                Steering::Done(steered) => return Ok(steered),
                Steering::Answering(sent) => sent,
            };
            let answer = sent.answer(None).await.map_err(|error| describe(&error))?;
            match answer.get("outcome").unwrap_or(&Value::Null) {
                outcome if outcome == Steered::Injected.word() => Ok(Steered::Injected),
                outcome if outcome == Steered::PromptRequired.word() => Ok(Steered::PromptRequired),
                outcome => Err(format!("The agent answered a steer with {outcome}")),
            }
        }
    }

    async fn cancel(&mut self) -> Result<(), String> {
        let sent = self.driver.rpc.notify(
            AGENT_METHOD_NAMES.session_cancel,
            params(CancelNotification::new(self.kept.session_id.clone()))?,
        );
        if self.driver.sink.running() {
            let mut turns = self.driver.turns.locked();
            turns.cancelled = turns.prompted;
            turns.prompt_settled.notify_waiters();
        }
        if std::mem::take(&mut self.driver.turns.locked().unprompted) {
            self.driver
                .finish_background_commands(states::Task::Stopped);
            self.driver.sink.work_ended(StopReason::Cancelled);
        }
        sent
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
        if self.driver.antigravity {
            if antigravity::launch_args(mode)
                != antigravity::launch_args(self.launched_permission_mode)
            {
                self.launch.permission_mode = mode;
                return Ok(());
            }
            self.apply_approval_option(mode).await?;
            self.launch.permission_mode = mode;
            return Ok(());
        }
        if self.launch.provider == "hermes"
            && (mode == PermissionMode::Bypass)
                != (self.launch.permission_mode == PermissionMode::Bypass)
        {
            if self.kept.can_load {
                return self.relaunch(mode).await;
            }
            return Err(
                "Hermes reads HERMES_YOLO_MODE only at process startup and this session cannot reload; restart the chat to change YOLO mode."
                    .to_owned(),
            );
        }
        if let Some(mode_id) = permission_mode_id(&self.launch.provider, mode, &self.kept.setup)? {
            self.set_mode(mode_id).await?;
        } else {
            self.apply_approval_option(mode).await?;
        }
        self.launch.permission_mode = mode;
        Ok(())
    }

    fn needs_permission_sync(&self) -> bool {
        self.needs_antigravity_relaunch()
    }

    async fn sync_permission_mode(&mut self) -> Result<(), String> {
        if self.needs_antigravity_relaunch() {
            self.relaunch(self.launch.permission_mode).await?;
        }
        Ok(())
    }

    async fn set_config(&mut self, config_id: &str, value: &str) -> Result<Value, String> {
        if config_id == "model" && self.kept.model_outside_config {
            self.set_model(value).await?;
        } else {
            self.set_option(config_id, value).await?;
        }
        Ok(self
            .kept
            .setup
            .get("configOptions")
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn authenticate(&mut self, method_id: &str) -> Result<(), String> {
        self.driver
            .call(
                AGENT_METHOD_NAMES.authenticate,
                json!({ "methodId": method_id }),
                None,
            )
            .await
            .map(|_| ())
    }

    async fn stop_task(&mut self, task_id: &str) -> Result<(), String> {
        let stop = air::StopAsyncTask {
            session_id: self.kept.session_id.clone(),
            async_task_id: task_id.to_owned(),
        };
        self.driver.rpc.send_for(
            air::StopAsyncTask::METHOD,
            params(stop)?,
            Purpose::StopTask(task_id.to_owned()),
        )
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Err("This agent cannot edit a sent message".into())
    }

    async fn closed(&self) -> String {
        self.process.ended().await
    }

    fn pid(&self) -> u32 {
        self.process.pid()
    }

    fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<String>>> {
        Some(self.process.exit_watch())
    }

    fn reloadable(&self) -> bool {
        self.kept.can_load
    }

    async fn stop(self) {
        let Self {
            process,
            driver,
            reading,
            launch: _,
            launched_permission_mode: _,
            kept: _,
            tools_token,
            mcp_ready_after: _,
        } = self;
        drop(tools_token);
        drop(reading);
        drop(driver);
        process.stop().await;
    }

    async fn release(self) -> Result<(Value, Released), String> {
        let Self {
            process,
            driver,
            reading,
            launch: _,
            launched_permission_mode,
            mut kept,
            tools_token,
            mcp_ready_after: _,
        } = self;
        kept.tools_token = tools_token.as_deref().map(str::to_owned);
        let handed = process::hand_over(process, reading, "The agent", |_| AcpState {
            rpc: driver.rpc.state(),
            turns: std::mem::take(&mut *driver.turns.locked()),
            gateway_calls: driver.gateway_calls.snapshot(),
            launched_permission_mode: Some(launched_permission_mode),
            kept,
        })
        .await?;
        let _ = tools_token.disarm();
        Ok(handed)
    }

    fn adopt(
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        (process, writer, lines): (Process, Writer, Lines),
    ) -> Result<Self, String> {
        let mut state: AcpState =
            serde_json::from_value(state).map_err(|error| error.to_string())?;
        let token = state.kept.tools_token.take();
        if let Some(token) = token.as_deref() {
            crate::server::callers::register_tools_token(&launch.agent_id, token);
        }
        let tools_token = TokenGuard::armed(&launch.agent_id, token);
        if state.turns.session_id.is_empty() {
            state.turns.session_id = state.kept.session_id.clone();
        }
        state.turns.embedded_context = state.kept.embedded_context;
        state.turns.images = state.kept.images;
        state.turns.model_catalog_empty =
            is_antigravity(launch) && !pickers::offers_any(&state.kept.setup, "model");
        let adopted = reconcile_adopted_turns(&mut state.turns, &state.rpc.waiting, sink.running());
        let driver = Driver {
            rpc: Rpc::restored(writer, state.rpc),
            sink,
            turns: Arc::new(Mutex::new(state.turns)),
            servers: server_names(launch),
            compact: compact_word(launch),
            free_models: on_free_models(launch),
            antigravity: is_antigravity(launch),
            account_config: crate::launch::named_account("antigravity", &launch.env)
                .map(str::to_owned),
            subagents: Default::default(),
            gateway_calls: Arc::new(antigravity::GatewayCalls::restored(state.gateway_calls)),
            asked_questions: Arc::default(),
        };
        let (reading, _) = Reading::start(driver.clone(), lines);
        if adopted.stale_compacting {
            driver.sink.compaction_over();
        }
        if adopted.stale_unprompted {
            driver.finish_background_commands(states::Task::Stopped);
            driver.sink.work_ended(StopReason::Cancelled);
        }
        if let Some((turn, end)) = adopted.orphaned_turn {
            let ending = driver.clone();
            sikemux_base::runtime::spawn_task(async move {
                ending.finish_turn(turn, end);
            });
        }
        Ok(Self {
            process,
            driver,
            reading,
            launch: launch.clone(),
            launched_permission_mode: state
                .launched_permission_mode
                .unwrap_or(launch.permission_mode),
            kept: state.kept,
            tools_token,
            mcp_ready_after: None,
        })
    }

    fn responder(&self, reply: Asked) -> Respond {
        self.driver.responder(reply)
    }
}

fn upsert_env(env: &mut Vec<EnvVariable>, name: &str, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    let mut updated = false;
    env.retain_mut(|entry| {
        if entry.name != name {
            return true;
        }
        if updated {
            return false;
        }
        entry.value = value.to_owned();
        updated = true;
        true
    });
    if !updated {
        env.push(EnvVariable::new(name, value));
    }
}

fn find_offered_choice(choices: &Value, default_only: bool) -> Option<String> {
    let list = choices.as_array()?;
    for choice in list {
        if let Some(value) = choice
            .get("value")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            if !default_only
                || choice
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                return Some(value.to_owned());
            }
        }
        if let Some(nested) = find_offered_choice(&choice["options"], default_only) {
            return Some(nested);
        }
    }
    None
}

fn fallback_offered_model(setup: &Value) -> Option<String> {
    let options =
        pickers::config_option(setup, |option| option["id"] == "model")?.get("options")?;
    find_offered_choice(options, true).or_else(|| find_offered_choice(options, false))
}

/// Resolves which model Antigravity should apply after `session/new` or `session/load`.
/// Keeps `saved` when offered; when `saved` or the resumed session's current model is
/// stale/retired while the live catalog is populated, falls back to a live offered model.
pub(super) fn resolve_antigravity_model(setup: &Value, saved: Option<&str>) -> Option<String> {
    if let Some(saved) = saved.filter(|model| pickers::offers(setup, "model", model)) {
        return Some(saved.to_owned());
    }
    if !pickers::offers_any(setup, "model") {
        return None;
    }
    let current = pickers::current_choice(setup, "model")
        .filter(|value| !value.is_empty() && pickers::offers(setup, "model", value));
    if saved.is_some() {
        current.or_else(|| fallback_offered_model(setup))
    } else if current.is_some() {
        None
    } else {
        fallback_offered_model(setup)
    }
}
