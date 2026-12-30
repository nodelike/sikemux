//! How the core starts an agent: the launch it builds from what the person
//! chose, with Sikemux's tools and the agent's environment, for terminals and
//! chats alike. Every chat, however it starts, passes through here or
//! [`own_tools`].

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::{ServeCore, ServeParts};
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::ServerCore;
pub use sikemux_calls::launching::{SessionTaken, SmartPickParams, StartParams};
use sikemux_view::prefs::PreferenceChange;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::agent_accounts::{by_hand, BUILT_IN};
use crate::agent_catalog::AgentKind;
use crate::launch::homes;
use crate::launch::terminal::{self, TerminalRun};
use crate::launch::tools::{Tools, TOOLS_SERVER};
use crate::launch::{AgentSpec, PermissionMode};
use crate::sessions::roots::account_root;
use serde_json::{json, Value};
use sikemux_fold::UpdateKind;
use sikemux_process::vars;
use sikemux_pty::launch::{LaunchKind, PtyAgentProfile, PtyContext, PtyDirectCommand};
use sikemux_view::workspace::WorkspaceAgent;
use sikemux_wire::protocol::{
    ask, ChatAccount, ChatLaunch, ChatStart, Continuation, Event, LaunchIdentity, RequestId,
    SessionId, SpawnTarget, TerminalSpawn, WAKE_WAIT,
};

use super::chat;
use super::connection::{blocking, ClientConn};
use super::egress_proxy::EgressGrant;
use super::model_proxy::Grant as ModelGrant;
use super::prepare::{prepare_task, prepare_terminal};
use super::session::PendingStart;
use super::workspace::{
    launcher_of, new_agent, ChatChoice, LauncherId, ResumeChoice, SessionChoice,
};
use super::{lifecycle, Core, CoreError, CoreResult};
use crate::launch::providers::MODEL_TOKEN_SLOT;

/// Where this core's agents reach their tools; none for a core without a
/// tool endpoint.
pub(crate) fn tools(core: &Core) -> Option<Tools> {
    let config = &core.config();
    Some(Tools {
        executable: sikemux_process::files::real_path(std::env::current_exe().ok()?).ok()?,
        endpoint: config.cli_endpoint.clone()?,
        data_dir: config.data_dir.clone(),
    })
}

/// Points an agent's temporary files at a folder of its own on disk where `/tmp` is held in
/// memory, as on many Linux hosts, so they take no memory from builds. Claude Code reads
/// `CLAUDE_CODE_TMPDIR`, not `TMPDIR`.
fn own_temp(core: &Core, agent_id: &str) -> Vec<(String, String)> {
    if !sikemux_process::machine::tmp_in_memory() {
        return Vec::new();
    }
    let Some(folder) =
        sikemux_process::files::create_agent_temp_dir(core.config().data_dir.as_deref(), agent_id)
    else {
        return Vec::new();
    };
    let folder = folder.to_string_lossy().into_owned();
    vec![
        ("CLAUDE_CODE_TMPDIR".to_owned(), folder.clone()),
        ("TMPDIR".to_owned(), folder),
    ]
}

/// Deletes the temporary files a closed agent left.
pub(crate) fn clear_temp(core: &Core, agent_id: &str) {
    sikemux_process::files::remove_agent_temp_dir(core.config().data_dir.as_deref(), agent_id);
}

const TERMINAL_FIRST_ONLY: &str =
    "Antigravity's own terminal runs only on its first account. Start a chat to use another.";

/// Gives a terminal agent its tools, its account and the connected model providers, and
/// answers with what keeps its token for them good. A launch that cannot be told about the
/// tools still runs.
pub(crate) async fn terminal_agent(
    core: &Arc<Core>,
    spawn: &mut TerminalSpawn,
) -> Option<ModelGrant> {
    let (Some(command), Some(context)) = (spawn.direct_command.as_mut(), spawn.context.as_ref())
    else {
        return None;
    };
    let agent_type = context.agent_type.clone()?;
    if let Some(agent_id) = context.agent_id.as_deref() {
        spawn.env.extend(own_temp(core, agent_id));
    }
    if let (Some(agent_id), Some(tools)) = (context.agent_id.as_deref(), tools(core)) {
        let cwd = PathBuf::from(spawn.cwd.clone().unwrap_or_default());
        let git = project_has_git(core, &cwd);
        let instructions = if AgentKind::from_name(&agent_type) == Some(AgentKind::Hermes) {
            let simulator = simulator_offered(core, agent_id, &cwd).await;
            Some(crate::cli::manifest::instructions_for_project(
                simulator, git,
            ))
        } else {
            None
        };
        match tools
            .terminal_for_workspace(
                agent_id,
                &agent_type,
                &command.program,
                instructions.as_deref(),
                git,
            )
            .await
        {
            Ok(given) => spawn.env.extend(given.apply(&mut command.args)),
            Err(error) => {
                eprintln!("sikemux core: Sikemux tools are unavailable to this agent: {error}")
            }
        }
    }
    let profile = command.profile.as_ref();
    let mirror_provider = agent_type.clone();
    let spec = AgentSpec {
        provider: agent_type,
        executable_path: None,
        config_path: profile.and_then(|profile| profile.config_path.clone()),
        environment_keys: profile
            .map(|profile| profile.environment_keys.clone())
            .unwrap_or_default(),
    };
    let program = command.program.clone();
    let owner = core.clone();
    let mut listed: BTreeMap<String, String> = spawn.env.clone().into_iter().collect();
    let launch = blocking(move || {
        let mut unused_args = Vec::new();
        let told = owner
            .workspaces()
            .list_connected(&spec.provider, &mut listed, &mut unused_args);
        if let Err(error) = told {
            eprintln!("sikemux core: {error}");
        }
        Ok((spec.launch(program.into(), BTreeMap::new()), listed))
    })
    .await;
    let Ok((launch, mut listed)) = launch else {
        return None;
    };
    spawn.env.extend(launch.env);
    let cwd = PathBuf::from(spawn.cwd.clone().unwrap_or_default());
    let project_key = (!context.session_id.is_empty()).then_some(context.session_id.as_str());
    super::yolo_policy::enforce_terminal_args_for_project(
        core,
        project_key,
        &cwd,
        &mut command.args,
    );
    let mirror_dirs = super::memory::mirror::ensure_permitted_scope_dirs_for_project(
        core,
        &cwd.to_string_lossy(),
    );
    sikemux_agents::launch::skills::apply_research_mirrors(
        &mirror_provider,
        &mirror_dirs,
        &mut command.args,
        &mut listed,
    );
    let grant = core
        .model_proxy()
        .grant(
            core,
            &mut listed,
            &mut [],
            None,
            &cwd,
            super::model_proxy::GrantMetadata {
                agent_id: context.agent_id.clone(),
                session_id: context.agent_id.clone(),
            },
        )
        .inspect_err(|error| eprintln!("sikemux core: {error}"))
        .ok()
        .flatten();
    if grant.is_none() {
        listed.retain(|_, value| !value.contains(MODEL_TOKEN_SLOT));
    }
    spawn.env.extend(listed);
    grant
}

/// Starts a terminal agent as its record says, on its saved session and the
/// account it runs on, below the screen of `continues` when it carries one on,
/// and answers its terminal. An agent whose terminal runs already, or that
/// another caller is starting, answers that terminal instead. Every terminal
/// agent, however it starts, starts here.
pub(crate) async fn start_terminal(
    core: &Arc<Core>,
    agent_id: &str,
    size: (u16, u16),
    continues: Option<Continuation>,
) -> CoreResult<SessionId> {
    lifecycle::start_once(
        core,
        agent_id,
        || running_terminal(core, agent_id),
        || launch_terminal(core, agent_id, size, continues),
    )
    .await
}

/// Starts again the terminal of each terminal agent a client brought on screen whose
/// terminal ended, as it does with the core before or when the agent sleeps.
pub(crate) fn show_terminals(core: &Arc<Core>, agent_ids: &[String]) {
    for agent_id in agent_ids {
        let ended = core
            .workspaces()
            .agent(agent_id)
            .is_some_and(|agent| agent.terminal)
            && running_terminal(core, agent_id).is_none();
        if !ended {
            continue;
        }
        let (core, agent_id) = (core.clone(), agent_id.clone());
        sikemux_base::runtime::spawn_task(async move {
            let size = super::spare::opening_size(&core);
            if let Err(error) = start_terminal(&core, &agent_id, size, None).await {
                eprintln!("sikemux core: {agent_id}'s terminal did not start again: {error}");
            }
        });
    }
}

/// The agent's terminal, unless it ended or is being stopped.
fn running_terminal(core: &Core, agent_id: &str) -> Option<SessionId> {
    let pty = core.workspaces().agent(agent_id)?.pty_id?;
    core.session(pty)
        .filter(|session| session.is_running() && !session.is_killed())
        .map(|_| pty)
}

async fn launch_terminal(
    core: &Arc<Core>,
    agent_id: &str,
    (cols, rows): (u16, u16),
    continues: Option<Continuation>,
) -> CoreResult<SessionId> {
    let _waking = super::worktree::agent::waking(core, agent_id).await?;
    super::worktree::agent::restore(core, agent_id).await?;
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    if agent.resume_id.is_none() {
        super::session_watch::note_launch(core, &agent).await;
    }
    let project = core.workspaces().project_info(&agent.project);
    let book = core.workspaces().accounts().unwrap_or_default();
    let profile = agent.profile_id.as_deref().and_then(|id| book.profile(id));
    let first = profile.is_some_and(|profile| profile.config_path.is_none())
        || (agent.profile_id.as_deref()).is_none_or(|id| id.starts_with(BUILT_IN));
    if by_hand(&agent.provider) && !first {
        return Err(TERMINAL_FIRST_ONLY.into());
    }
    if let Some(reason) = super::yolo_policy::refuses_agent(core, &agent.cwd, &agent.provider) {
        return Err(CoreError::from(reason));
    }
    let (permission_mode, _) = super::yolo_policy::enforce_launch_for_project(
        core,
        Some(&agent.project),
        &agent.cwd,
        agent.permission_mode,
        &agent.provider,
    );
    let run = TerminalRun {
        resume_id: agent.resume_id.as_deref(),
        permission_mode,
        model: agent.model.as_deref(),
        effort: agent.effort.as_deref(),
    };
    let cwd = agent.cwd.to_string_lossy().into_owned();
    let env = match AgentKind::from_name(&agent.provider) {
        Some(AgentKind::Claude) => {
            let config_path = profile.and_then(|profile| profile.config_path.as_deref());
            let root = account_root(AgentKind::Claude, config_path, &BTreeMap::new());
            chat::terminal_cache_env(&agent.cwd, root.as_deref())
                .into_iter()
                .collect()
        }
        _ => Default::default(),
    };
    let program = terminal_program(
        &agent.provider,
        profile.and_then(|profile| profile.executable_path.as_deref()),
    )
    .await;
    let replace_stale = continues.is_none();
    let mut args = terminal::args(&agent.provider, &run);
    super::yolo_policy::enforce_terminal_args_for_project(
        core,
        Some(&agent.project),
        &agent.cwd,
        &mut args,
    );
    let spawn = TerminalSpawn {
        cols,
        rows,
        cwd: Some(cwd.clone()),
        startup: None,
        direct_command: Some(PtyDirectCommand {
            program,
            args,
            profile: profile.map(|profile| PtyAgentProfile {
                config_path: profile.config_path.clone(),
                environment_keys: profile.environment_keys.clone(),
            }),
        }),
        context: Some(PtyContext {
            session_id: agent.project.clone(),
            session_name: project.map(|project| project.name).unwrap_or_default(),
            session_kind: LaunchKind::Project,
            project: Some(cwd),
            window_id: None,
            pane_id: None,
            agent_id: Some(agent.id.clone()),
            agent_type: Some(agent.provider.clone()),
            initial_prompt_submitted: false,
            shell_integration: false,
        }),
        env,
        continues,
    };
    let target = Box::new(SpawnTarget::Terminal(spawn));
    let pending = self::spawn(core.clone(), core.launch_identity(), target, None).await?;
    let id = pending.id();
    pending.start(core);
    let mut previous_pty = None;
    core.workspaces().edit_agent(agent_id, |agent| {
        previous_pty = agent.pty_id;
        agent.pty_id = Some(id);
        agent.terminal = true;
        agent.asleep = false;
    })?;
    if replace_stale {
        if let Some(stale) = previous_pty
            .filter(|previous| *previous != id)
            .and_then(|previous| core.session(previous))
            .filter(|session| !session.is_running())
        {
            core.remove_session(&stale);
        }
    }
    core.workspaces().woke(agent_id);
    Ok(id)
}

/// Whether `cwd` belongs to a Git-backed workspace (a direct Git checkout, a project with
/// attached Git repositories, or a Space home whose space contains a Git-backed project).
/// Gated purely on structural repository presence (Rule #134).
pub(crate) fn project_has_git(core: &Core, cwd: &Path) -> bool {
    if cwd.as_os_str().is_empty() {
        return false;
    }
    if crate::git::is_git_repo(cwd) {
        return true;
    }
    let resolved = core.workspaces().project_of(cwd);
    let Some(project) = core
        .workspaces()
        .project_by_path_or_id(&resolved)
        .or_else(|| {
            core.workspaces()
                .project_by_path_or_id(&cwd.to_string_lossy())
        })
    else {
        return false;
    };
    if project.has_repos() {
        return true;
    }
    if project.space_home {
        if let Some(space_id) = project.space.as_deref() {
            return core
                .workspaces()
                .projects_in_space(space_id)
                .into_iter()
                .filter(|candidate| !candidate.space_home)
                .any(|candidate| {
                    candidate.has_repos() || crate::git::is_git_repo(&candidate.path)
                });
        }
    }
    false
}

/// Whether `agent_id` (falling back to `fallback_agent_id`) runs inside a Git-backed workspace.
pub(crate) fn agent_has_git(core: &Core, agent_id: &str, fallback_agent_id: Option<&str>) -> bool {
    let cwd_of = |id: &str| {
        core.workspaces()
            .agent(id)
            .map(|agent| agent.cwd)
            .or_else(|| core.chats().get(id).map(|chat| chat.launch.cwd.clone()))
            .or_else(|| {
                core.names()
                    .get(id)
                    .map(|named| PathBuf::from(named.project))
            })
    };
    cwd_of(agent_id)
        .or_else(|| fallback_agent_id.and_then(cwd_of))
        .as_deref()
        .is_some_and(|dir| project_has_git(core, dir))
}

/// Gives a chat about to start the tools that are its own, only for its agent.
pub(crate) fn own_tools(core: &Core, launch: &mut ChatLaunch) {
    let git = project_has_git(core, &launch.cwd);
    launch
        .env
        .insert(vars::AGENT_ID.into(), launch.agent_id.clone());
    launch.env.insert(
        vars::PROJECT_GIT.into(),
        if git { "1" } else { "0" }.to_owned(),
    );
    let temp = own_temp(core, &launch.agent_id);
    launch.env.extend(temp);
    // Isolated external A2A sessions carry ExternalChatTaint from birth and must never mount
    // personal research mirror directories.
    if core
        .space()
        .taint()
        .external_chat(&launch.agent_id)
        .is_none()
    {
        let mirror_dirs = super::memory::mirror::ensure_permitted_scope_dirs_for_project(
            core,
            &launch.cwd.to_string_lossy(),
        );
        sikemux_agents::launch::skills::apply_research_mirrors(
            &launch.provider,
            &mirror_dirs,
            &mut launch.args,
            &mut launch.env,
        );
    }
    let Some(tools) = tools(core) else {
        return;
    };
    if AgentKind::from_name(&launch.provider) == Some(AgentKind::Pi) {
        match tools.pi_extension() {
            Ok(path) => {
                launch.env.insert(
                    vars::PI_EXTENSION.into(),
                    path.to_string_lossy().into_owned(),
                );
            }
            Err(error) => eprintln!("sikemux core: {error}"),
        }
    }
    let antigravity = AgentKind::from_name(&launch.provider) == Some(AgentKind::Antigravity);
    match tools.chat_server_for_workspace(
        &launch.agent_id,
        false,
        antigravity,
        git,
        Some(&launch.cwd),
    ) {
        Ok(server) => {
            launch
                .mcp_servers
                .retain(|entry| entry.get("name").and_then(Value::as_str) != Some(TOOLS_SERVER));
            launch.mcp_servers.push(server);
        }
        Err(error) => {
            eprintln!("sikemux core: Sikemux tools are unavailable to this chat: {error}")
        }
    }
}

pub(crate) async fn tool_instructions(
    core: &Core,
    _provider: &str,
    agent_id: &str,
    cwd: &Path,
) -> String {
    let simulator = simulator_offered(core, agent_id, cwd).await;
    let git = project_has_git(core, cwd);
    sikemux_corekit::cli::manifest::instructions_for_project(simulator, git)
}

/// Whether `agent_id` is offered the simulator tools on its desk.
pub(crate) async fn simulator_offered(core: &Core, agent_id: &str, cwd: &Path) -> bool {
    let request = crate::cli::protocol::HarnessRequest {
        id: String::new(),
        project: cwd.to_string_lossy().into_owned(),
        method: crate::cli::protocol::SIM_OFFERED_METHOD.to_owned(),
        params: json!({}),
        agent_id: Some(agent_id.to_owned()),
    };
    let Ok(request) = serde_json::to_value(&request) else {
        return false;
    };
    let Ok(call) = core.window().call(
        sikemux_wire::protocol::WindowCall::Harness { request },
        "drive the iOS Simulator",
        false,
        Some(agent_id),
    ) else {
        return false;
    };
    super::harness::answer_of(core, call, std::time::Duration::from_secs(2), String::new())
        .await
        .is_ok_and(|answer| answer.get("offered") == Some(&Value::Bool(true)))
}

/// Gives a Hermes or Grok chat its own home with the skills library and tool
/// instructions, unless it has one. Answers whether the launch changed.
pub(crate) async fn own_home(core: &Core, launch: &mut ChatLaunch) -> bool {
    let private = AgentKind::from_name(&launch.provider).and_then(homes::private);
    if private.is_none_or(|(home, _)| launch.env.contains_key(home.variable)) {
        return false;
    }
    let Some(tools) = tools(core) else {
        return false;
    };
    let instructions = if AgentKind::from_name(&launch.provider) == Some(AgentKind::Hermes)
        && launch.mcp_servers.iter().any(|server| {
            server.get("name").and_then(Value::as_str) == Some(crate::launch::tools::TOOLS_SERVER)
        }) {
        let simulator = simulator_offered(core, &launch.agent_id, &launch.cwd).await;
        let git = project_has_git(core, &launch.cwd);
        Some(crate::cli::manifest::instructions_for_project(
            simulator, git,
        ))
    } else {
        None
    };
    tools
        .chat_home(
            &launch.agent_id,
            &launch.provider,
            &launch.program,
            instructions.as_deref(),
            &mut launch.env,
        )
        .await;
    true
}

pub(crate) struct Launch {
    pub agent_id: String,
    pub project: Option<String>,
    pub launcher: String,
    pub cwd: PathBuf,
    pub permission_mode: Option<PermissionMode>,
    pub model: Option<String>,
    /// The hosted model provider it runs on in place of its maker's account.
    pub model_provider: Option<String>,
    pub effort: Option<String>,
    /// The provider's session to load instead of opening a new one.
    pub resume_id: Option<String>,
    pub account: Option<ChatAccount>,
    pub fallbacks: Vec<ChatAccount>,
    /// The program to run in place of the launcher's own, for a chat a client started with one.
    pub program: Option<PathBuf>,
    /// A new chat whose agent starts only once the person writes in it or sends to it.
    pub waits_for_person: bool,
}

/// Starts the chat `chosen` describes, with `by` hearing it from its first
/// event. Every chat a person starts or wakes, from any client, starts here.
pub(crate) async fn start(
    core: &Arc<Core>,
    by: Option<&Arc<ClientConn>>,
    mut chosen: Launch,
) -> CoreResult<Arc<chat::Chat>> {
    let provider_kind = LauncherId::parse(&chosen.launcher).kind;
    if let Some(reason) = super::yolo_policy::refuses_agent(core, &chosen.cwd, provider_kind) {
        return Err(CoreError::from(reason));
    }
    let notice = place(core, &mut chosen).await;
    let off_org = super::org_routes::refused(
        core,
        &chosen.cwd,
        chosen.model_provider.as_deref(),
        chosen.model.as_deref(),
    );
    if off_org.is_some() {
        chosen.model_provider = None;
        chosen.model = None;
    }
    let launcher = core.workspaces().launcher(&chosen.launcher)?;
    let program = match chosen.program {
        Some(program) => program,
        None => launcher.agent.program().await?,
    };
    let launcher_id = launcher.id.clone();
    let waits_for_person = chosen.waits_for_person;
    let owner = core.clone();
    let (cwd, model_provider, model) = (chosen.cwd, chosen.model_provider, chosen.model);
    let mut launch = blocking(move || {
        owner
            .workspaces()
            .chat_launch(&launcher, program, &cwd, model_provider.as_deref(), model)
            .map_err(CoreError::from)
    })
    .await?;
    if off_org.is_some() {
        super::org_routes::forget_route(core, &chosen.agent_id);
    }
    let notice = (off_org.as_deref())
        .map(super::org_routes::moved_notice)
        .or(notice);
    launch.agent_id = chosen.agent_id;
    launch.resume_id = chosen.resume_id;
    if let Some(mode) = chosen.permission_mode {
        launch.permission_mode = mode;
    }
    let agent_project = core
        .workspaces()
        .agent(&launch.agent_id)
        .map(|agent| agent.project);
    let project_key = chosen.project.as_deref().or(agent_project.as_deref());
    let (clamped_mode, yolo_denied) = super::yolo_policy::enforce_launch_for_project(
        core,
        project_key,
        &launch.cwd,
        launch.permission_mode,
        &launch.provider,
    );
    launch.permission_mode = clamped_mode;
    let notice = yolo_denied
        .as_deref()
        .map(|reason| {
            let subtitle = match clamped_mode {
                PermissionMode::Auto => "Running in Auto approval mode.",
                _ => "Running in standard approval mode.",
            };
            sikemux_fold::update::notice("warning", reason, Some(subtitle))
        })
        .or(notice);
    launch.effort = chosen.effort;
    launch.fallbacks = chosen.fallbacks;
    // The launcher set the folder the agent runs in; the account chosen for it moves it there.
    if let Some(account) = chosen.account {
        launch = chat::on_account(&launch.provider.clone(), &launch, &account);
    }
    let starting = chat::Starting {
        waits_for_person,
        briefed: false,
        notice,
    };
    if let Some(session) = launch.resume_id.as_deref() {
        chat::unshelve(core, &launch.agent_id, Some(session)).await;
    }
    let started = chat::begin_as(core, launch, by, Some(launcher_id), starting)?;
    core.changed(What::Event(&Event::ChatBegun {
        chat: Box::new(started.info()),
    }));
    Ok(started)
}

/// The account smart accounts would start a new chat of `launcher` in `project` on, and why, so a
/// client can say it before the chat exists. None when the launcher names its account or smart
/// accounts would not pick one.
pub(crate) async fn smart_pick(
    core: &Arc<Core>,
    params: SmartPickParams,
) -> CoreResult<Option<sikemux_view::chat::AccountMove>> {
    let kind = LauncherId::parse(&params.launcher).kind.to_owned();
    let mut chosen = Launch {
        agent_id: String::new(),
        project: Some(params.project.clone()),
        launcher: params.launcher,
        cwd: core.workspaces().project_path(&params.project)?,
        permission_mode: None,
        model: core
            .workspaces()
            .model_pick(&kind)
            .and_then(|pick| pick.model),
        model_provider: None,
        effort: None,
        resume_id: None,
        account: None,
        fallbacks: Vec::new(),
        program: None,
        waits_for_person: true,
    };
    Ok(place(core, &mut chosen)
        .await
        .map(|notice| sikemux_view::chat::AccountMove {
            label: (notice.get("label").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned(),
            from: None,
            reason: sikemux_view::chat::MoveReason::Chosen,
            placed: (notice.get("why").and_then(Value::as_str)).map(str::to_owned),
        }))
}

/// Puts a chat that names only its agent on the account smart accounts picks for it, and
/// answers what the chat says of that once its agent is up. A chat that names its account, as
/// one the person picked or one woken on the account it ran on, keeps it. One shown to the person
/// before its agent starts is placed at once, on the readings already kept.
async fn place(core: &Arc<Core>, chosen: &mut Launch) -> Option<Value> {
    let named = LauncherId::parse(&chosen.launcher);
    if named.account.is_some() || chosen.account.is_some() || chosen.model_provider.is_some() {
        return None;
    }
    let kind = named.kind.to_owned();
    let book = core.workspaces().accounts().unwrap_or_default();
    let accounts = (book.clone().with_built_ins().profiles.iter())
        .filter(|profile| profile.provider == kind)
        .count();
    if accounts < 2 {
        return None;
    }
    let model = model_of(core, &book, &kind, chosen.model.clone());
    let chat = super::agent_accounts::Placing {
        model: model.clone(),
        person: false,
        cwd: Some(chosen.cwd.clone()),
    };
    let chosen_id = book.chosen(&kind);
    let chosen_stuck = || {
        !crate::agent_accounts::can_keep(&book, &kind, &chosen_id, &chosen.cwd)
            || super::agent_accounts::is_full(&book, &kind, &chosen_id, model.as_deref())
    };
    let placed = if book.smart {
        let freshening = super::agent_accounts::freshen(core.clone(), book.clone(), kind.clone());
        match chosen.waits_for_person {
            true => drop(sikemux_base::runtime::spawn_task(freshening)),
            false => freshening.await,
        }
        super::agent_accounts::placement(&book, &kind, &chat, |_| true).or_else(|| {
            chosen_stuck()
                .then(|| super::agent_accounts::with_quota(&book, &kind, &chat))
                .flatten()
        })
    } else if by_hand(&kind) {
        None
    } else {
        chosen_stuck()
            .then(|| super::agent_accounts::with_quota(&book, &kind, &chat))
            .flatten()
    }?;
    let id = LauncherId::on(&kind, &placed.id).to_string();
    let launcher = core
        .workspaces()
        .launcher(&id)
        .ok()
        .filter(|found| found.id == id)?;
    chosen.launcher = id;
    let label = book
        .with_built_ins()
        .profile(&placed.id)
        .map_or(launcher.label, crate::agent_accounts::known_name);
    Some(json!({
        "sessionUpdate": UpdateKind::AccountSwitched,
        "account": placed.id,
        "label": label,
        "reason": "placed",
        "why": placed.why,
    }))
}

/// The model a new chat of `kind` will run: the one chosen, else the agent's own default as its
/// settings name it, else the one its last session started on. None when all that says is
/// "default".
pub(super) fn model_of(
    core: &Core,
    book: &crate::agent_accounts::Book,
    kind: &str,
    chosen: Option<String>,
) -> Option<String> {
    let config_path = (book.clone().with_built_ins().profile(&book.chosen(kind)))
        .and_then(|profile| profile.config_path.clone());
    chosen
        .or_else(|| {
            crate::agent_accounts::defaults::configured_default_model(kind, config_path.as_deref())
        })
        .or_else(|| {
            let options = core.workspaces().launcher_options(kind)?;
            crate::acp::pickers::current_choice(&json!({ "configOptions": options }), "model")
        })
        .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case("default"))
}

/// Starts an agent of the workspace as its record says, on its saved
/// conversation and the account it last ran on, or with `waits_for_person`
/// lists it to start once the person writes in it.
pub(crate) async fn start_agent(
    core: &Arc<Core>,
    by: Option<&Arc<ClientConn>>,
    agent_id: &str,
    waits_for_person: bool,
) -> CoreResult<Arc<chat::Chat>> {
    let _waking = super::worktree::agent::waking(core, agent_id).await?;
    super::worktree::agent::restore(core, agent_id).await?;
    let Some(kept) = core.workspaces().kept_launch(agent_id) else {
        // Untracked remote `host-projects` workers rest with their saved launch and session id;
        // resume them in place without inserting a workspace record.
        let (mut launch, origin, _) = core
            .chats()
            .resting_snapshot(agent_id)
            .ok_or_else(|| CoreError::from("that agent is no longer on this host"))?;
        if let Some(why) = super::yolo_policy::kept_elsewhere(core, &launch.cwd) {
            return Err(why.into());
        }
        let (clamped_mode, yolo_denied) = super::yolo_policy::enforce_launch_for_project(
            core,
            None,
            &launch.cwd,
            launch.permission_mode,
            &launch.provider,
        );
        launch.permission_mode = clamped_mode;
        let notice = yolo_denied.as_deref().map(|reason| {
            let subtitle = match clamped_mode {
                PermissionMode::Auto => "Running in Auto approval mode.",
                _ => "Running in standard approval mode.",
            };
            sikemux_fold::update::notice("warning", reason, Some(subtitle))
        });
        let starting = chat::Starting {
            waits_for_person,
            briefed: true,
            notice,
        };
        let started = chat::start(core, launch, origin, None, starting)?;
        core.changed(What::Event(&Event::ChatBegun {
            chat: Box::new(started.info()),
        }));
        core.changed(What::View);
        super::hosts::route::rows_moved(core);
        return Ok(started);
    };
    let agent = kept.agent;
    let chosen = Launch {
        agent_id: agent.id.clone(),
        project: Some(agent.project.clone()),
        launcher: launcher_of(&agent),
        cwd: agent.cwd,
        permission_mode: Some(agent.permission_mode),
        model: agent.model,
        model_provider: agent.model_provider,
        effort: agent.effort,
        account: kept.account,
        fallbacks: kept.fallbacks,
        program: kept.program,
        waits_for_person,
        resume_id: agent.resume_id,
    };
    start(core, by, chosen).await
}

/// Starts an agent's chat as its record says unless it runs already, and
/// answers once its session is ready or says why it never got there; with
/// `waits_for_person`, once it is listed to start when the person writes.
pub(crate) async fn start_saved(
    core: &Arc<Core>,
    agent_id: &str,
    waits_for_person: bool,
) -> CoreResult<()> {
    lifecycle::ensure_running(core, agent_id, waits_for_person).await?;
    let started = core.chats().running(agent_id)?;
    if started.unstarted() {
        return Ok(());
    }
    chat::until_started(core, started).await.map(drop)
}

/// Restarts an untracked chat (for example a remote worker in a managed host mirror) in place
/// on its worktree without creating a workspace record. Validates policy and launcher before
/// stopping any live chat so a rejected target leaves the worker intact.
pub(crate) async fn restart_untracked(
    core: &Arc<Core>,
    plan: crate::server::chat_above::RestartChat,
) -> CoreResult<()> {
    if let Some(reason) = super::yolo_policy::refuses_agent(core, &plan.cwd, &plan.provider) {
        return Err(CoreError::from(reason));
    }
    let same_kind_launcher = plan
        .launcher
        .as_deref()
        .filter(|id| LauncherId::parse(id).kind == plan.provider)
        .map(str::to_owned);
    let launcher_hint = plan
        .profile_id
        .as_deref()
        .map(|profile| LauncherId::on(&plan.provider, profile).to_string())
        .or(same_kind_launcher);
    let lead = super::workspace::Lead {
        provider: String::new(),
        launch: None,
        launcher: launcher_hint,
        permission_mode: Some(plan.permission_mode),
    };
    let owner = core.clone();
    let provider = plan.provider.clone();
    let cwd = plan.cwd.clone();
    let model = plan.model.clone();
    let model_provider = plan.model_provider.clone();
    let (mut launch, launcher) = blocking(move || {
        owner
            .workspaces()
            .worker_launch(
                &lead,
                &provider,
                &cwd,
                model,
                super::workspace::Paid::By(model_provider),
            )
            .map_err(CoreError::from)
    })
    .await?;
    launch.agent_id = plan.agent_id.clone();
    launch.effort = plan.effort;
    let kind = crate::agent_catalog::AgentKind::from_name(&launch.provider);
    launch.resume_id = plan
        .resume_id
        .filter(|id| crate::sessions::is_session_id(kind, id));
    let project_key = core
        .workspaces()
        .agent(&plan.agent_id)
        .map(|agent| agent.project);
    let (clamped_mode, yolo_denied) = super::yolo_policy::enforce_launch_for_project(
        core,
        project_key.as_deref(),
        &launch.cwd,
        launch.permission_mode,
        &launch.provider,
    );
    launch.permission_mode = clamped_mode;
    let notice = yolo_denied.as_deref().map(|reason| {
        let subtitle = match clamped_mode {
            PermissionMode::Auto => "Running in Auto approval mode.",
            _ => "Running in standard approval mode.",
        };
        sikemux_fold::update::notice("warning", reason, Some(subtitle))
    });
    core.chats().resets.cancel(&plan.agent_id);
    core.chats().stop_and_wait(&plan.agent_id).await;
    let origin = chat::Origin {
        started_by: plan.started_by,
        launcher,
    };
    let starting = chat::Starting {
        waits_for_person: plan.waits_for_person,
        briefed: true,
        notice,
    };
    let started = chat::start(core, launch, origin, None, starting)?;
    core.changed(What::Event(&Event::ChatBegun {
        chat: Box::new(started.info()),
    }));
    core.changed(What::View);
    super::hosts::route::rows_moved(core);
    if !started.unstarted() {
        chat::until_started(core, started).await?;
    }
    super::hosts::route::rows_moved(core);
    Ok(())
}

/// Answers [`StartParams`]: starts the agent as its record says, anew when it asks to be.
pub(crate) async fn start_asked(core: &Arc<Core>, params: StartParams) -> CoreResult<()> {
    let waiting = (core.chats().running(&params.agent_id)).is_ok_and(|chat| chat.unstarted());
    if params.again && waiting {
        core.chats().stop_and_wait(&params.agent_id).await;
    }
    start_saved(core, &params.agent_id, params.waits_for_person).await
}

/// Wakes an agent on its saved session: in its terminal for one that runs there, otherwise
/// its chat, answering once it is ready.
pub(crate) async fn wake(core: &Arc<Core>, agent_id: String) -> CoreResult<()> {
    super::swarm_safety::check_not_frozen(core).map_err(CoreError::from)?;
    let _governor_permit = if super::chief::is_chief(core, &agent_id) {
        None
    } else {
        let agent = core.workspaces().agent(&agent_id);
        let project = core
            .names()
            .get(&agent_id)
            .map(|named| named.project)
            .or_else(|| agent.as_ref().map(|a| a.project.clone()))
            .unwrap_or_default();
        let title = format!(
            "Wake {}",
            super::names::at_name(&core.names().name_or_id(&agent_id))
        );
        let cli = agent.as_ref().map(|a| a.provider.clone());
        Some(
            super::swarm_safety::admit_spawn(
                core,
                super::swarm_safety::SpawnTicketRequest {
                    agent_id: Some(agent_id.clone()),
                    lead_id: None,
                    lead_name: None,
                    project,
                    title,
                    cli,
                    read_only: false,
                },
            )
            .await
            .map_err(CoreError::from)?,
        )
    };
    if core
        .workspaces()
        .agent(&agent_id)
        .is_some_and(|agent| agent.terminal)
    {
        let size = super::spare::opening_size(core);
        return start_terminal(core, &agent_id, size, None).await.map(drop);
    }
    wake_chat(core, agent_id).await.map(drop)
}

/// Wakes an agent's chat and answers once it is ready, so a client taking it
/// up next finds it there. If resuming fails because the CLI no longer has the
/// saved session, clears the dead `resume_id` and retries once with a fresh session.
pub(crate) async fn wake_chat(core: &Arc<Core>, agent_id: String) -> CoreResult<()> {
    match wake_chat_once(core, &agent_id).await {
        Ok(()) => Ok(()),
        Err(error)
            if crate::acp::failure::session_gone(&error.to_string())
                && core
                    .workspaces()
                    .agent(&agent_id)
                    .is_some_and(|agent| agent.resume_id.is_some()) =>
        {
            let _ = core
                .workspaces()
                .edit_agent(&agent_id, |agent| agent.resume_id = None);
            core.chats().stop_and_wait(&agent_id).await;
            wake_chat_once(core, &agent_id).await
        }
        Err(error) => Err(error),
    }
}

async fn wake_chat_once(core: &Arc<Core>, agent_id: &str) -> CoreResult<()> {
    let deadline = tokio::time::Instant::now() + WAKE_WAIT;
    tokio::time::timeout_at(deadline, lifecycle::ensure_running(core, agent_id, false))
        .await
        .map_err(|_| CoreError::from("the chat did not wake in time"))??;
    tokio::time::timeout_at(deadline, chat::until_ready(core, agent_id))
        .await
        .map_err(|_| CoreError::from("the chat did not wake in time"))?
        .map(drop)
}

/// Starts a new chat in one of the projects and answers `client` once its
/// session is ready.
pub(crate) fn start_chat(
    core: &Arc<Core>,
    client: &Arc<ClientConn>,
    request_id: RequestId,
    choice: ChatChoice,
) {
    let (core, client) = (core.clone(), client.clone());
    sikemux_base::runtime::spawn_task(async move {
        let result = start_new(&core, Some(&client), choice).await;
        client.answer::<ask::StartChat>(request_id, result);
    });
}

pub(crate) async fn resume_session(
    core: &Arc<Core>,
    session: SessionChoice,
) -> CoreResult<SessionTaken> {
    let mut choice =
        core.workspaces()
            .session_choice(session, &core.chats().list(), &core.triggers().held())?;
    prefer_ran_launcher(core, &mut choice);
    let project = choice.project.clone();
    let (agent_id, _) = start_new(core, None, choice).await?;
    Ok(SessionTaken { agent_id, project })
}

/// The agent `agent_id`, open: itself while it is, else the session it ran taken up again as
/// from Recent, on the account it ran on, or the agent that already has that session open.
/// A session the saved ones no longer list is still taken up from what the agent's record
/// keeps, and the chat says so if its CLI cannot load it.
pub(crate) async fn reopen_agent(core: &Arc<Core>, agent_id: String) -> CoreResult<SessionTaken> {
    let taken = take_up_again(core, agent_id.clone()).await?;
    super::now::reopened(core, &agent_id);
    Ok(taken)
}

/// The person takes a closed agent up again, which counts as their writing to it, so it stays
/// open the hour it would after they did.
pub(crate) async fn person_reopens(core: &Arc<Core>, agent_id: String) -> CoreResult<SessionTaken> {
    let taken = reopen_agent(core, agent_id).await?;
    core.seen().person_wrote(&taken.agent_id);
    Ok(taken)
}

fn ran_for_reopen(core: &Core, agent_id: &str) -> CoreResult<crate::server::names::RanSession> {
    let mut ran = (core.names().ran_session(agent_id))
        .ok_or_else(|| CoreError::from("Sikemux no longer keeps which session it ran"))?;
    if let Some(profile) = core
        .workspaces()
        .closed_agent(agent_id)
        .and_then(|was| was.profile_id)
    {
        ran.profile = Some(profile);
    }
    Ok(ran)
}

async fn take_up_again(core: &Arc<Core>, agent_id: String) -> CoreResult<SessionTaken> {
    let project_of = |agent: &str| core.workspaces().agent_projects().remove(agent);
    if let Some(project) = project_of(&agent_id) {
        return Ok(SessionTaken { agent_id, project });
    }
    let ran = ran_for_reopen(core, &agent_id)?;
    let saved = {
        let (core, session, cli) = (core.clone(), ran.session_id.clone(), ran.provider.clone());
        blocking(move || super::saved::locate(&core, &session, Some(&cli)).map_err(Into::into))
            .await
            .ok()
    };
    if let Some((open, _)) = saved.as_ref().and_then(|saved| saved.open.clone()) {
        let project = match project_of(&open) {
            Some(project) => project,
            None => core.workspaces().project_holding(&ran.project)?.0,
        };
        return Ok(SessionTaken {
            agent_id: open,
            project,
        });
    }
    let mut choice = (core.workspaces()).ran_choice(
        &ran,
        (saved.as_ref()).map(|saved| (saved.title.as_str(), saved.project.as_path())),
        &core.chats().list(),
        &core.triggers().held(),
    )?;
    choice.title = choice.title.or(ran.title);
    let project = choice.project.clone();
    let (agent_id, _) = start_new(core, None, choice).await?;
    Ok(SessionTaken { agent_id, project })
}

/// Starts a new chat that waits for the person, and answers with its agent.
pub(crate) async fn start_waiting(core: &Arc<Core>, choice: ChatChoice) -> CoreResult<String> {
    let (agent_id, _) = start_new(core, None, choice).await?;
    Ok(agent_id)
}

/// The provider a saved session of `kind` last ran on, and its model unless `model` is
/// chosen, so taking the session up again keeps running there.
async fn resumed_on(
    core: &Arc<Core>,
    kind: &str,
    session: String,
    model: Option<String>,
) -> (Option<String>, Option<String>) {
    let Some(agent) = AgentKind::from_name(kind) else {
        return (None, model);
    };
    let core = core.clone();
    let last = blocking(move || {
        Ok(
            crate::sessions::last_model(agent, &session).and_then(|(provider, last_model)| {
                let provider = core.workspaces().providers()?.named_by_agent(&provider)?;
                Some((provider.id.clone(), last_model))
            }),
        )
    });
    match last.await {
        Ok(Some((id, last_model))) => (Some(id), model.or(Some(last_model))),
        _ => (None, model),
    }
}

pub(crate) async fn start_new(
    core: &Arc<Core>,
    client: Option<&Arc<ClientConn>>,
    choice: ChatChoice,
) -> CoreResult<(String, ChatStart)> {
    let kind = LauncherId::parse(&choice.launcher).kind.to_owned();
    let agent_id = match &choice.resume_id {
        Some(session) => (core.names()).returning_id(Some(&kind), session, core.open_agents()),
        None => crate::server::names::new_agent_id(),
    };
    let project = core.workspaces().project_path(&choice.project)?;
    let was = (choice.resume_id.is_some())
        .then(|| core.workspaces().closed_agent(&agent_id))
        .flatten();
    let mut choice = choice;
    if let Some(was) = &was {
        choice.permission_mode = choice.permission_mode.or(Some(was.permission_mode));
        choice.effort = choice.effort.or(was.effort.clone());
    }
    let branch = (was.as_ref())
        .and_then(|was| was.worktree.as_ref())
        .map(|tree| tree.branch.clone());
    let cwd = (choice.cwd.clone()).or_else(|| was.as_ref().map(|was| was.cwd.clone()));
    let _reopening = match &cwd {
        Some(cwd) => Some(super::worktree::removal::reopening(core, cwd).await),
        None => None,
    };
    let resumed = match cwd {
        Some(cwd) => Some(
            blocking(move || Ok(super::worktree::agent::resumed_in(&cwd, branch.as_deref())?))
                .await?,
        ),
        None => None,
    };
    let (cwd, worktree) = resumed.as_ref().map_or((project, None), |resumed| {
        (resumed.cwd.clone(), resumed.worktree.clone())
    });
    if let Some(reason) = super::yolo_policy::refuses_agent(core, &cwd, &kind) {
        return Err(CoreError::from(reason));
    }
    let terminal = (core.workspaces().terminal_launcher(&choice.launcher)).or_else(|| {
        (choice.terminal)
            .then(|| core.workspaces().launcher(&choice.launcher).ok())
            .flatten()
    });
    if let Some(launcher) = terminal {
        let (terminal_mode, _) = super::yolo_policy::enforce_launch_for_project(
            core,
            Some(&choice.project),
            &cwd,
            choice.permission_mode.unwrap_or(launcher.permission_mode),
            &launcher.agent.provider,
        );
        core.workspaces().put_agent(WorkspaceAgent {
            profile_id: LauncherId::parse(&launcher.id).account.map(str::to_owned),
            resume_id: choice.resume_id,
            worktree,
            terminal: true,
            ..new_agent(
                agent_id.clone(),
                kind.clone(),
                choice.project,
                cwd,
                terminal_mode,
            )
        })?;
        super::workspace::retitle(core, &agent_id, choice.title, false);
        if let Some(resumed) = &resumed {
            super::worktree::agent::set_up_made_again(core, &agent_id, resumed);
        }
        let size = super::spare::opening_size(core);
        if let Err(error) = start_terminal(core, &agent_id, size, None).await {
            super::workspace::close_gone(core, std::slice::from_ref(&agent_id));
            return Err(error);
        }
        remember_kind(core, &kind);
        return Ok((agent_id, not_started()));
    }
    let pick = (choice.resume_id.is_none())
        .then(|| core.workspaces().model_pick(&kind))
        .flatten()
        .unwrap_or_default();
    let (model_provider, model) = match &choice.resume_id {
        Some(session) => resumed_on(core, &kind, session.clone(), choice.model).await,
        None => (None, choice.model.or(pick.model)),
    };
    let chosen = Launch {
        agent_id: agent_id.clone(),
        project: Some(choice.project.clone()),
        launcher: choice.launcher,
        cwd,
        permission_mode: choice.permission_mode,
        model,
        model_provider,
        effort: choice.effort.or(pick.effort),
        resume_id: choice.resume_id,
        account: None,
        fallbacks: Vec::new(),
        program: None,
        waits_for_person: true,
    };
    let started = start(core, client, chosen).await?;
    super::workspace::retitle(core, &agent_id, choice.title, false);
    if let Some(mut worktree) = worktree {
        super::ports::checkout::claim(core, &mut worktree);
        core.workspaces()
            .edit_agent(&agent_id, |agent| agent.worktree = Some(worktree))?;
    }
    if let Some(resumed) = &resumed {
        super::worktree::agent::set_up_made_again(core, &agent_id, resumed);
    }
    if let Some(was) = was {
        put_back(core, was);
    }
    remember_kind(core, &kind);
    if started.unstarted() {
        return Ok((agent_id, not_started()));
    }
    let start = chat::until_started(core, started).await?;
    Ok((agent_id, start))
}

/// Gives an agent taken up again what it had when it closed and its session does not keep: its
/// place under its lead or beside the chat it asked aside of, while that is open, and the
/// person's name and labels for it.
pub(crate) fn put_back(core: &Core, was: WorkspaceAgent) {
    let open = |agent: &Option<String>| {
        agent
            .clone()
            .filter(|agent| core.workspaces().agent(agent).is_some())
    };
    let (lead, side_of) = (open(&was.lead), open(&was.side_of));
    let put = core.workspaces().edit_agent(&was.id, |agent| {
        agent.lead = agent.lead.take().or(lead);
        agent.side_of = agent.side_of.take().or(side_of);
        agent.tags = was.tags.clone();
        agent.keep_alive = was.keep_alive;
        if was.renamed {
            agent.title = was.title.clone();
            agent.renamed = true;
        }
    });
    if let Err(error) = put {
        eprintln!("sikemux core: a reopened agent did not get back what it had: {error}");
    }
    core.workspaces().reopened(&was.id);
    super::now::reopened(core, &was.id);
}

/// What a client starting an agent hears before its chat session has begun, or of an
/// agent that runs in its terminal.
fn not_started() -> ChatStart {
    ChatStart {
        session_id: String::new(),
        capabilities: Value::Null,
        setup: Value::Null,
    }
}

/// Keeps the kind of agent a chat was started as, so a project with no agent of its own
/// starts its next chat as that kind.
fn remember_kind(core: &Core, kind: &str) {
    if core.preferences().get().last_agent_type.as_deref() == Some(kind) {
        return;
    }
    if let Err(error) =
        super::preferences::set(core, PreferenceChange::LastAgentType(Some(kind.into())))
    {
        eprintln!("sikemux core: the kind of agent last started was not kept: {error}");
    }
}

/// When a resumed chat has a recorded account profile from when it last ran, prefers that
/// account's launcher over the default account stamped by the Recent scan.
fn prefer_ran_launcher(core: &Core, choice: &mut ChatChoice) {
    let Some(session) = choice.resume_id.as_deref() else {
        return;
    };
    let kind = LauncherId::parse(&choice.launcher).kind;
    let agent_id = core
        .names()
        .returning_id(Some(kind), session, core.open_agents());
    let Some(profile) = core
        .workspaces()
        .closed_agent(&agent_id)
        .and_then(|was| was.profile_id)
        .or_else(|| core.names().ran_session(&agent_id)?.profile)
    else {
        return;
    };
    let ran_on = LauncherId::on(kind, &profile).to_string();
    let known = core.workspaces().terminal_launcher(&ran_on).is_some()
        || core
            .workspaces()
            .launcher(&ran_on)
            .is_ok_and(|launcher| launcher.id == ran_on);
    if known {
        choice.launcher = ran_on;
    }
}

/// Takes up a recent chat again, answering like [`start_chat`].
pub(crate) fn resume_chat(
    core: &Arc<Core>,
    client: &Arc<ClientConn>,
    request_id: RequestId,
    choice: ResumeChoice,
) {
    match core
        .workspaces()
        .resume_choice(choice, &core.chats().list(), &core.triggers().held())
    {
        Ok(mut choice) => {
            prefer_ran_launcher(core, &mut choice);
            start_chat(core, client, request_id, choice);
        }
        Err(error) => client.respond(request_id, Err(error)),
    }
}

/// Whether the terminal would run an agent on an account its terminal cannot be held to.
fn on_added_account(spawn: &TerminalSpawn) -> bool {
    let agent = spawn
        .context
        .as_ref()
        .and_then(|context| context.agent_type.as_deref());
    agent.is_some_and(by_hand)
        && (spawn.direct_command.as_ref())
            .and_then(|command| command.profile.as_ref())
            .is_some_and(|profile| profile.config_path.is_some())
}

pub(crate) async fn spawn(
    core: Arc<Core>,
    launch: LaunchIdentity,
    mut target: Box<SpawnTarget>,
    started_by: Option<String>,
) -> CoreResult<PendingStart> {
    let folder = match target.as_ref() {
        SpawnTarget::Task { request } => Some(request.cwd.clone()),
        SpawnTarget::Terminal(spawn) => (spawn.context.as_ref())
            .and_then(|context| context.project.clone())
            .filter(|project| !project.is_empty())
            .or_else(|| spawn.cwd.clone()),
    };
    if let Some(why) =
        folder.and_then(|folder| super::yolo_policy::kept_elsewhere(&core, Path::new(&folder)))
    {
        return Err(why.into());
    }
    let mut model_grant = None;
    if let SpawnTarget::Terminal(spawn) = target.as_mut() {
        core.spares().note_size(spawn.cols, spawn.rows);
        if on_added_account(spawn) {
            return Err(TERMINAL_FIRST_ONLY.into());
        }
        model_grant = terminal_agent(&core, spawn).await;
    }

    // Resolve Layer 3 containment (OS sandbox + taint-coupled loopback EgressProxy).
    // Zero overhead when containment is inactive (standard untainted workflow).
    let containment = prepare_containment(&core, target.as_mut(), model_grant.is_some()).await?;

    blocking(move || {
        let mut prepared = match *target {
            SpawnTarget::Terminal(mut spawn) => {
                let folder = spawn.cwd.clone().or_else(|| {
                    spawn
                        .context
                        .as_ref()
                        .and_then(|context| context.project.clone())
                        .filter(|project| !project.is_empty())
                });
                if let Some(folder) = &folder {
                    give_agent_environment(&core, folder, &mut spawn.env);
                    super::ports::checkout::give(&core, Path::new(folder), &mut spawn.env);
                }
                let resumed = super::activity_log::resumed_by(&spawn);
                let prepared = prepare_terminal(&launch, spawn)?;
                let owner = &prepared.owner;
                if let Some(resumed) = resumed {
                    super::activity_log::terminal_launched(&core, owner, resumed);
                }
                if let (Some(agent_id), Some(folder)) = (&owner.agent_id, folder) {
                    core.name_agent(
                        agent_id,
                        std::path::Path::new(&folder),
                        owner.agent_type.as_deref(),
                        None,
                    );
                }
                prepared
            }
            SpawnTarget::Task { mut request } => {
                give_agent_environment(&core, &request.cwd, &mut request.env);
                super::ports::checkout::give(&core, Path::new(&request.cwd), &mut request.env);
                prepare_task(&launch, request)?
            }
        };
        if containment.clear_sandbox_loopback_env {
            prepared.command.env_remove(SANDBOX_LOOPBACK_PORTS_ENV);
        }
        if let Some(policy) = containment.sandbox_policy.as_ref() {
            let enforced = apply_sandbox_to_command(&mut prepared.command, policy)?;
            if enforced {
                prepared.owner.loopback_containment = match &policy.network {
                    sikemux_sandbox::NetworkPolicy::LoopbackProxyOnly { .. } => {
                        if containment.workspace_loopback_allowed {
                            Some(super::prepare::LoopbackContainment::LoopbackProxyOnly)
                        } else {
                            Some(super::prepare::LoopbackContainment::LoopbackProxyOnlyStrict)
                        }
                    }
                    sikemux_sandbox::NetworkPolicy::DenyAll => {
                        Some(super::prepare::LoopbackContainment::DenyAll)
                    }
                    sikemux_sandbox::NetworkPolicy::Unrestricted => None,
                };
            }
        }
        prepared.owner.started_by = started_by;
        prepared.model_grant =
            model_grant.map(|grant| Box::new(grant) as super::session::ModelGrant);
        prepared.egress_grant = containment
            .egress_grant
            .map(|grant| Box::new(grant) as super::session::ModelGrant);
        super::session::spawn_session(&core, prepared)
    })
    .await
}

pub(crate) const SANDBOX_LOOPBACK_PORTS_ENV: &str = "SIKEMUX_SANDBOX_LOOPBACK_PORTS";
/// Dedicated non-ephemeral, non-checkout-block port pool for per-process Seatbelt self-loopback
/// bind+connect (e.g. unit tests or film stand-in servers on `main`). Disjoint from standard
/// services (`1..=20_999`), worktree blocks (`21_000..=30_999`), and macOS ephemerals (`49_152+`).
const SANDBOX_SELF_LOOPBACK_FIRST: u16 = 31_000;
const SANDBOX_SELF_LOOPBACK_LAST: u16 = 39_999;
const SANDBOX_SELF_LOOPBACK_COUNT: usize = 4;
static NEXT_SANDBOX_SELF_PORT_OFFSET: std::sync::Mutex<u16> = std::sync::Mutex::new(0);

#[derive(Default)]
struct ContainmentPlan {
    egress_grant: Option<EgressGrant>,
    sandbox_policy: Option<sikemux_sandbox::SandboxPolicy>,
    workspace_loopback_allowed: bool,
    clear_sandbox_loopback_env: bool,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct WorkspaceLoopbackPorts {
    allowed: Vec<u16>,
    self_bindable: Vec<u16>,
}

async fn prepare_containment(
    core: &Arc<Core>,
    target: &mut SpawnTarget,
    has_model_proxy: bool,
) -> CoreResult<ContainmentPlan> {
    let (agent_id, project_dir, cwd) = match target {
        SpawnTarget::Task { request } => (
            request.agent_id.clone(),
            PathBuf::from(&request.project),
            PathBuf::from(&request.cwd),
        ),
        SpawnTarget::Terminal(spawn) => {
            let agent = spawn
                .context
                .as_ref()
                .and_then(|c| c.agent_id.clone())
                .filter(|id| !id.is_empty());
            let project = spawn
                .context
                .as_ref()
                .and_then(|c| c.project.as_deref())
                .filter(|p| !p.is_empty())
                .map(PathBuf::from);
            let dir = spawn
                .cwd
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .or_else(|| project.clone())
                .unwrap_or_default();
            (agent, project.unwrap_or_else(|| dir.clone()), dir)
        }
    };
    let Some(agent_id) = agent_id else {
        return Ok(ContainmentPlan::default());
    };

    let org_policy = super::yolo_policy::resolve_for_cwd(core, &cwd)
        .or_else(|| super::yolo_policy::resolve_for_agent(core, &agent_id))
        .unwrap_or_default();
    let taint = core.space().taint().state(&agent_id);
    let env_override = std::env::var("SIKEMUX_SANDBOX").ok();
    let Some(mode) = desired_sandbox_mode(&org_policy, &taint, env_override.as_deref()) else {
        return Ok(ContainmentPlan::default());
    };

    if let SpawnTarget::Task { request } = target {
        if taint.external_chat.is_none() && org_blocks_uncontained(&org_policy).is_none() {
            if core.tasks().take_uncontained_once(&request.execution_id) {
                return Ok(ContainmentPlan::default());
            }
        } else {
            core.tasks().clear_uncontained_once(&request.execution_id);
        }
    }

    let workspace_loopback_allowed = mode == sikemux_sandbox::SandboxMode::WorkspaceWrite
        && taint.external_chat.is_none()
        && !project_dir.as_os_str().is_empty();
    let macos_per_port_loopback =
        cfg!(target_os = "macos") && sikemux_sandbox::probe_capability().network_enforced;

    let (grant, network, self_bindable_ports) =
        if org_policy.egress_mode == sikemux_drivers::policy::EgressMode::Offline {
            (None, sikemux_sandbox::NetworkPolicy::DenyAll, Vec::new())
        } else {
            let grant = core
                .egress_proxy()
                .issue_grant(core, &agent_id, cwd.clone())
                .await
                .map_err(|err| CoreError::from(format!("failed to start EgressProxy: {err}")))?;
            let workspace_ports = if workspace_loopback_allowed {
                let core_for_ports = core.clone();
                let project_for_ports = project_dir.clone();
                let cwd_for_ports = cwd.clone();
                let agent_for_ports = agent_id.clone();
                blocking(move || {
                    Ok(workspace_loopback_ports(
                        &core_for_ports,
                        &project_for_ports,
                        &cwd_for_ports,
                        &agent_for_ports,
                        macos_per_port_loopback,
                    ))
                })
                .await
                .unwrap_or_default()
            } else {
                WorkspaceLoopbackPorts::default()
            };
            // On macOS, Seatbelt enforces exact per-port loopback rules at the kernel level, so
            // setting NO_PROXY for loopback lets proxy-aware HTTP clients reach allowed workspace
            // ports while every unallowed localhost port still fails closed with EPERM.
            let allow_loopback_no_proxy =
                has_model_proxy || (macos_per_port_loopback && !workspace_ports.allowed.is_empty());
            let env_vars = grant.env_vars(allow_loopback_no_proxy);
            match target {
                SpawnTarget::Task { request } => {
                    for (k, v) in env_vars {
                        request.env.insert(k, v);
                    }
                }
                SpawnTarget::Terminal(spawn) => {
                    for (k, v) in env_vars {
                        spawn.env.insert(k, v);
                    }
                }
            }
            let mut allowed_ports = vec![grant.port()];
            if has_model_proxy {
                if let Some(model_port) = core.model_proxy().port() {
                    allowed_ports.push(model_port);
                }
            }
            allowed_ports.extend(workspace_ports.allowed);
            (
                Some(grant),
                sikemux_sandbox::NetworkPolicy::LoopbackProxyOnly { allowed_ports },
                workspace_ports.self_bindable,
            )
        };

    let clear_sandbox_loopback_env = if macos_per_port_loopback && !self_bindable_ports.is_empty() {
        let joined = self_bindable_ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(",");
        match target {
            SpawnTarget::Task { request } => {
                request
                    .env
                    .insert(SANDBOX_LOOPBACK_PORTS_ENV.to_owned(), joined);
            }
            SpawnTarget::Terminal(spawn) => {
                spawn
                    .env
                    .insert(SANDBOX_LOOPBACK_PORTS_ENV.to_owned(), joined);
            }
        }
        false
    } else {
        match target {
            SpawnTarget::Task { request } => {
                request.env.remove(SANDBOX_LOOPBACK_PORTS_ENV);
            }
            SpawnTarget::Terminal(spawn) => {
                spawn.env.remove(SANDBOX_LOOPBACK_PORTS_ENV);
            }
        }
        true
    };

    let workspace_root = if cwd.as_os_str().is_empty() {
        std::env::temp_dir()
    } else {
        cwd
    };
    let workspace_root_str = workspace_root.to_string_lossy().into_owned();
    // Point contained `scripts/shots.mjs` runs at a per-workspace isolated directory rather than
    // granting write access to the host-trusted `<cache_dir>/shots` binary cache or shared temp.
    let shots_home_grant = if mode == sikemux_sandbox::SandboxMode::WorkspaceWrite {
        let prepared = prepare_sandbox_shots_home(&workspace_root);
        match (&prepared, target) {
            (Some(shots), SpawnTarget::Task { request }) => {
                request.env.insert(
                    "SIKEMUX_SHOTS_HOME".to_owned(),
                    shots.env_path.to_string_lossy().into_owned(),
                );
            }
            (Some(shots), SpawnTarget::Terminal(spawn)) => {
                spawn.env.insert(
                    "SIKEMUX_SHOTS_HOME".to_owned(),
                    shots.env_path.to_string_lossy().into_owned(),
                );
            }
            (None, SpawnTarget::Task { request }) => {
                request.env.remove("SIKEMUX_SHOTS_HOME");
            }
            (None, SpawnTarget::Terminal(spawn)) => {
                spawn.env.remove("SIKEMUX_SHOTS_HOME");
            }
        }
        prepared.and_then(|shots| shots.extra_writable_root)
    } else {
        None
    };
    let mut policy = match mode {
        sikemux_sandbox::SandboxMode::ReadOnly => {
            sikemux_sandbox::SandboxPolicy::read_only(workspace_root)
        }
        sikemux_sandbox::SandboxMode::WorkspaceWrite => {
            sikemux_sandbox::SandboxPolicy::workspace_write(workspace_root)
        }
        sikemux_sandbox::SandboxMode::Off => sikemux_sandbox::SandboxPolicy::off(workspace_root),
    };
    if let Some(writable_leaf) = shots_home_grant {
        policy = policy.with_extra_writable_root(writable_leaf);
    }
    let allow_scoped_pty = allow_scoped_pty_for_containment(mode, &taint);
    policy = policy
        .with_allow_scoped_pty(allow_scoped_pty)
        .with_network(network)
        .with_require_enforced(org_policy.enforce_fail_closed)
        .with_isolated_readable_parent(super::memory::mirror::mirrors_root());
    for mirror_dir in
        super::memory::mirror::ensure_permitted_scope_dirs_for_project(core, &workspace_root_str)
    {
        policy = policy.with_extra_readable_root(mirror_dir);
    }
    if let Some(account_dir) = core.config().data_dir.as_deref() {
        policy = policy.with_sikemux_account_dir(account_dir);
        for runtime_subdir in ["agent-bin", "agent-zsh", "agent-hook", "agent-hooks"] {
            policy = policy.with_runtime_readonly_dir(account_dir.join(runtime_subdir));
        }
    }

    Ok(ContainmentPlan {
        egress_grant: grant,
        sandbox_policy: Some(policy),
        workspace_loopback_allowed,
        clear_sandbox_loopback_env,
    })
}

struct SandboxShotsHome {
    env_path: PathBuf,
    extra_writable_root: Option<PathBuf>,
}

pub(crate) fn sandbox_shots_workspace_hash(workspace_root: &Path) -> String {
    use sha2::{Digest, Sha256};

    let canonical = sikemux_process::files::real_path(workspace_root)
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    hex::encode(digest.get(..8).unwrap_or(digest.as_slice()))
}

fn prepare_sandbox_shots_home(workspace_root: &Path) -> Option<SandboxShotsHome> {
    let hash = sandbox_shots_workspace_hash(workspace_root);

    #[cfg(target_os = "linux")]
    {
        // Linux bwrap mounts a fresh private `--tmpfs /tmp` per sandbox.
        Some(SandboxShotsHome {
            env_path: PathBuf::from(format!("/tmp/sikemux-shots-{hash}")),
            extra_writable_root: None,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        // macOS Seatbelt shares `/tmp` and `$TMPDIR` across sandboxes, so place each workspace's
        // shots home under `<cache_dir>/shots-sandbox/<16hex>` and grant write ONLY to that leaf.
        let cache_dir = sikemux_process::paths::cache_dir()?;
        prepare_sandbox_shots_home_in(&cache_dir, &hash)
    }
}

#[cfg(not(target_os = "linux"))]
fn prepare_sandbox_shots_home_in(cache_dir: &Path, hash: &str) -> Option<SandboxShotsHome> {
    std::fs::create_dir_all(cache_dir).ok()?;
    let parent = ensure_private_non_symlink_dir(&cache_dir.join("shots-sandbox"))?;
    let leaf = ensure_private_non_symlink_dir(&parent.join(hash))?;
    let canonical_parent = sikemux_process::files::real_path(&parent).ok()?;
    let canonical_leaf = sikemux_process::files::real_path(&leaf).ok()?;
    if canonical_leaf.parent() != Some(canonical_parent.as_path()) {
        return None;
    }
    Some(SandboxShotsHome {
        env_path: canonical_leaf.clone(),
        extra_writable_root: Some(canonical_leaf),
    })
}

#[cfg(not(target_os = "linux"))]
fn ensure_private_non_symlink_dir(path: &Path) -> Option<PathBuf> {
    let verify = |p: &Path| -> Option<PathBuf> {
        let meta = std::fs::symlink_metadata(p).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if (meta.permissions().mode() & 0o777) != 0o700 {
                let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700));
            }
        }
        Some(p.to_path_buf())
    };

    if std::fs::symlink_metadata(path).is_ok() {
        return verify(path);
    }

    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => verify(path),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => verify(path),
        Err(_) => None,
    }
}

pub(crate) fn org_blocks_loopback_ports(
    org_policy: &sikemux_drivers::policy::OrgAutonomyPolicy,
) -> Option<&'static str> {
    if org_policy.egress_mode == sikemux_drivers::policy::EgressMode::Offline {
        return Some("Offline organization policy forbids loopbackPorts");
    }
    if org_policy.effective_shell_risk_cap() == sikemux_drivers::policy::ShellRiskCap::ReadOnly {
        return Some("Read-only organization shell risk policy forbids loopbackPorts");
    }
    None
}

pub(crate) fn org_blocks_uncontained(
    org_policy: &sikemux_drivers::policy::OrgAutonomyPolicy,
) -> Option<&'static str> {
    if org_policy.egress_mode == sikemux_drivers::policy::EgressMode::Offline {
        return Some("Offline organization policy forbids uncontained process launches");
    }
    if org_policy.enforce_fail_closed {
        return Some("Fail-closed organization policy forbids uncontained process launches");
    }
    if org_policy.effective_shell_risk_cap() == sikemux_drivers::policy::ShellRiskCap::ReadOnly {
        return Some(
            "Read-only organization shell risk policy forbids uncontained process launches",
        );
    }
    None
}

pub(crate) fn desired_sandbox_mode(
    org_policy: &sikemux_drivers::policy::OrgAutonomyPolicy,
    taint: &super::space::taint::TaintState,
    env_override: Option<&str>,
) -> Option<sikemux_sandbox::SandboxMode> {
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        match raw.to_ascii_lowercase().as_str() {
            "0" | "off" | "false" => {
                if !org_policy.enforce_fail_closed {
                    return None;
                }
            }
            "read_only" | "readonly" | "ro" => return Some(sikemux_sandbox::SandboxMode::ReadOnly),
            "1" | "true" | "on" | "workspace_write" | "workspace" => {
                return Some(sikemux_sandbox::SandboxMode::WorkspaceWrite);
            }
            _ => {}
        }
    }

    let strict_org = org_policy.egress_mode != sikemux_drivers::policy::EgressMode::Standard
        || org_policy.max_autonomous_shell_risk.is_some()
        || org_policy.enforce_fail_closed;
    let is_tainted = taint.read_private || taint.read_untrusted;
    if !strict_org && !is_tainted {
        return None;
    }

    if org_policy.effective_shell_risk_cap() == sikemux_drivers::policy::ShellRiskCap::ReadOnly {
        Some(sikemux_sandbox::SandboxMode::ReadOnly)
    } else {
        Some(sikemux_sandbox::SandboxMode::WorkspaceWrite)
    }
}

/// Loopback ports owned by this checkout's own managed processes, its core-reserved worktree
/// port block, or verified-unused self-loopback ports for non-worktree runs on macOS Seatbelt —
/// never host services, Sikemux core listeners, or `sikemux.json` ports.
fn workspace_loopback_ports(
    core: &Core,
    project_dir: &Path,
    cwd: &Path,
    agent_id: &str,
    allocate_self_loopback_ports: bool,
) -> WorkspaceLoopbackPorts {
    workspace_loopback_ports_with_own_ports(
        core,
        project_dir,
        cwd,
        agent_id,
        super::ports::own_ports(),
        allocate_self_loopback_ports,
    )
}

fn workspace_loopback_ports_with_own_ports(
    core: &Core,
    project_dir: &Path,
    cwd: &Path,
    agent_id: &str,
    own_ports: Option<std::collections::HashSet<u16>>,
    allocate_self_loopback_ports: bool,
) -> WorkspaceLoopbackPorts {
    // Fail closed if core socket enumeration failed so core-owned ports can never leak.
    let Some(core_ports) = own_ports else {
        return WorkspaceLoopbackPorts::default();
    };
    let target_project = sikemux_process::files::real_path(project_dir)
        .unwrap_or_else(|_| project_dir.to_path_buf());
    let listeners = super::ports::listening_now(core);
    let mut allowed = Vec::new();
    let mut self_bindable = Vec::new();
    let mut owned_task_ports = std::collections::HashSet::new();
    let mut all_listening_ports = std::collections::HashSet::new();

    for listener in listeners {
        if listener.port == 0 {
            continue;
        }
        all_listening_ports.insert(listener.port);
        if listener.port == 53 || core_ports.contains(&listener.port) {
            continue;
        }
        let reachable_on_loopback = listener
            .address
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
        if !reachable_on_loopback {
            continue;
        }
        let super::ports::PortOwner::Task {
            agent_id: owner_agent,
            ..
        } = &listener.owner
        else {
            continue;
        };
        if owner_agent
            .as_deref()
            .is_some_and(|owner| owner != agent_id)
        {
            continue;
        }
        let Some(listener_project) = listener.project.as_deref() else {
            continue;
        };
        let listener_real = sikemux_process::files::real_path(listener_project)
            .unwrap_or_else(|_| PathBuf::from(listener_project));
        if listener_real != target_project {
            continue;
        }
        owned_task_ports.insert(listener.port);
        allowed.push(listener.port);
    }

    // Isolated worktree checkouts get a core-reserved 10-port block (lazily reserved via
    // `checkout::here`); admit unheld ports in that block so sibling processes started in any
    // order can bind and connect immediately.
    let checkout_first_port = (!cwd.as_os_str().is_empty())
        .then(|| super::ports::checkout::here(core, cwd).and_then(|here| here.first_port))
        .flatten()
        .or_else(|| {
            core.ports()
                .blocks
                .of(&target_project)
                .or_else(|| core.ports().blocks.of(project_dir))
                .map(|held| held.first_port)
        });
    if let Some(first_port) = checkout_first_port {
        let end = first_port.saturating_add(super::ports::blocks::BLOCK);
        for port in first_port..end {
            if port == 0 || port == 53 || core_ports.contains(&port) {
                continue;
            }
            if owned_task_ports.contains(&port) {
                allowed.push(port);
            } else if !super::ports::in_use(port) {
                allowed.push(port);
                self_bindable.push(port);
            }
        }
    } else if allocate_self_loopback_ports {
        for port in allocate_unused_self_loopback_ports(
            &core_ports,
            &all_listening_ports,
            SANDBOX_SELF_LOOPBACK_COUNT,
        ) {
            allowed.push(port);
            self_bindable.push(port);
        }
    }

    // Merge host-owned per-project trusted loopback ports (from task-trust.json) through the same
    // fail-closed filter.
    let main_project = super::tasks::main_project_root(core, project_dir, cwd);
    for port in core.tasks().trusted_loopback_ports(&main_project) {
        if port == 0 || port == 53 || core_ports.contains(&port) {
            continue;
        }
        allowed.push(port);
    }

    allowed.sort_unstable();
    allowed.dedup();
    self_bindable.sort_unstable();
    self_bindable.dedup();
    WorkspaceLoopbackPorts {
        allowed,
        self_bindable,
    }
}

fn allow_scoped_pty_for_containment(
    mode: sikemux_sandbox::SandboxMode,
    taint: &super::space::taint::TaintState,
) -> bool {
    mode == sikemux_sandbox::SandboxMode::WorkspaceWrite && taint.external_chat.is_none()
}

fn allocate_unused_self_loopback_ports_from(
    start_offset: u16,
    core_ports: &std::collections::HashSet<u16>,
    listening_ports: &std::collections::HashSet<u16>,
    count: usize,
) -> (Vec<u16>, u16) {
    let span = usize::from(SANDBOX_SELF_LOOPBACK_LAST - SANDBOX_SELF_LOOPBACK_FIRST + 1);
    let start = usize::from(start_offset) % span;
    let mut picked = Vec::with_capacity(count);
    let mut next_offset = start;
    for step in 0..span {
        if picked.len() >= count {
            break;
        }
        let offset = (start + step) % span;
        let port = SANDBOX_SELF_LOOPBACK_FIRST + offset as u16;
        if core_ports.contains(&port) || listening_ports.contains(&port) {
            continue;
        }
        if super::ports::in_use(port) {
            continue;
        }
        if std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_err() {
            continue;
        }
        picked.push(port);
        next_offset = (offset + 1) % span;
    }
    (picked, next_offset as u16)
}

fn allocate_unused_self_loopback_ports(
    core_ports: &std::collections::HashSet<u16>,
    listening_ports: &std::collections::HashSet<u16>,
    count: usize,
) -> Vec<u16> {
    let mut cursor = NEXT_SANDBOX_SELF_PORT_OFFSET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (picked, next_offset) =
        allocate_unused_self_loopback_ports_from(*cursor, core_ports, listening_ports, count);
    *cursor = next_offset;
    picked
}

fn apply_sandbox_to_command(
    command: &mut portable_pty::CommandBuilder,
    policy: &sikemux_sandbox::SandboxPolicy,
) -> CoreResult<bool> {
    let argv = command.get_argv();
    let Some((program, args)) = argv.split_first() else {
        return Ok(false);
    };
    let mut spec = sikemux_sandbox::CommandSpec::new(program.clone());
    spec.args = args.to_vec();
    spec.cwd = command.get_cwd().map(PathBuf::from);
    let wrapped = sikemux_sandbox::wrap_command(policy, spec)
        .map_err(|err| CoreError::from(err.to_string()))?;
    if !wrapped.enforced {
        return Ok(false);
    }
    let mut rebuilt = portable_pty::CommandBuilder::new(&wrapped.program);
    rebuilt.args(&wrapped.args);
    if let Some(dir) = &wrapped.cwd {
        rebuilt.cwd(dir);
    }
    for (key, _) in std::env::vars_os() {
        if command.get_env(&key).is_none() {
            rebuilt.env_remove(key);
        }
    }
    for (key, value) in command.iter_extra_env_as_str() {
        if policy.mode != sikemux_sandbox::SandboxMode::Off
            && matches!(key, "CARGO_MAKEFLAGS" | "MAKEFLAGS")
            && jobserver_fifo_denied_by_policy(value, policy)
        {
            rebuilt.env_remove(key);
            continue;
        }
        rebuilt.env(key, value);
    }
    if policy.mode != sikemux_sandbox::SandboxMode::Off {
        for key in ["CARGO_MAKEFLAGS", "MAKEFLAGS"] {
            if command
                .get_env(key)
                .and_then(|v| v.to_str())
                .is_some_and(|value| jobserver_fifo_denied_by_policy(value, policy))
            {
                rebuilt.env_remove(key);
            }
        }
    }
    *command = rebuilt;
    Ok(true)
}

/// Returns true when a `MAKEFLAGS`/`CARGO_MAKEFLAGS` value points at a GNU make FIFO jobserver
/// path that the sandbox policy denies writing (such as `~/.config/sikemux/jobs`), so cargo
/// does not fail to open the FIFO with `EPERM` and fall back to uncapped parallelism.
fn jobserver_fifo_denied_by_policy(flags: &str, policy: &sikemux_sandbox::SandboxPolicy) -> bool {
    let Some(fifo) = flags
        .split_whitespace()
        .find_map(|token| token.strip_prefix("--jobserver-auth=fifo:"))
        .filter(|path| !path.is_empty())
    else {
        return false;
    };
    let fifo_path = Path::new(fifo);
    if fifo_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return true;
    }
    if policy
        .deny_write_paths
        .iter()
        .any(|denied| fifo_path.starts_with(denied))
    {
        return true;
    }
    if policy.mode == sikemux_sandbox::SandboxMode::ReadOnly {
        return true;
    }
    let writable = std::iter::once(policy.workspace_root.as_path())
        .chain(policy.extra_writable_roots.iter().map(PathBuf::as_path))
        .any(|root| fifo_path.starts_with(root));
    let in_sandbox_tmp = cfg!(target_os = "macos")
        && (fifo_path.starts_with("/tmp")
            || fifo_path.starts_with("/private/tmp")
            || fifo_path.starts_with("/var/folders")
            || fifo_path.starts_with("/private/var/folders"));
    !writable && !in_sandbox_tmp
}

fn give_agent_environment(
    core: &Core,
    folder: &str,
    env: &mut std::collections::HashMap<String, String>,
) {
    let given = super::plugins::agent_environment(core, std::path::Path::new(folder));
    for (key, value) in given {
        env.entry(key).or_insert(value);
    }
}

async fn terminal_program(provider: &str, explicit: Option<&str>) -> String {
    let explicit = explicit.map(str::trim).filter(|path| !path.is_empty());
    if let Ok(resolved) = crate::launch::discovery::resolve(provider, explicit).await {
        return resolved.to_string_lossy().into_owned();
    }
    terminal_program_fallback(provider, explicit)
}

fn terminal_program_fallback(provider: &str, explicit: Option<&str>) -> String {
    if let Some(path) = explicit.map(str::trim).filter(|path| !path.is_empty()) {
        return sikemux_process::paths::expand_home(path)
            .to_string_lossy()
            .into_owned();
    }
    crate::agent_catalog::agent(provider)
        .map(|entry| {
            sikemux_process::paths::expand_home(entry.command)
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| provider.to_owned())
}

#[cfg(test)]
mod sandbox_jobserver_tests {
    use super::*;

    #[test]
    fn jobserver_fifo_denied_by_policy_strips_config_pool_but_keeps_workspace_and_fd_auth() {
        let workspace = PathBuf::from("/Users/alex/work/repo");
        let home = PathBuf::from("/Users/alex");
        let policy = sikemux_sandbox::SandboxPolicy::with_defaults(
            sikemux_sandbox::SandboxMode::WorkspaceWrite,
            workspace.clone(),
            Some(&home),
            None,
        );

        assert!(jobserver_fifo_denied_by_policy(
            "-j --jobserver-auth=fifo:/Users/alex/.config/sikemux/jobs",
            &policy
        ));
        assert!(jobserver_fifo_denied_by_policy(
            "-j --jobserver-auth=fifo:/Users/alex/.cache/other/jobs",
            &policy
        ));
        assert!(jobserver_fifo_denied_by_policy(
            "-j --jobserver-auth=fifo:/Users/alex/work/repo/../../.config/sikemux/jobs",
            &policy
        ));
        assert!(!jobserver_fifo_denied_by_policy(
            "-j --jobserver-auth=fifo:/Users/alex/work/repo/.jobs",
            &policy
        ));
        assert_eq!(
            jobserver_fifo_denied_by_policy("-j --jobserver-auth=fifo:/tmp/jobs", &policy),
            !cfg!(target_os = "macos")
        );
        assert!(!jobserver_fifo_denied_by_policy(
            "-j --jobserver-auth=3,4",
            &policy
        ));

        let ro_policy = sikemux_sandbox::SandboxPolicy::with_defaults(
            sikemux_sandbox::SandboxMode::ReadOnly,
            workspace,
            Some(&home),
            None,
        );
        assert!(jobserver_fifo_denied_by_policy(
            "-j --jobserver-auth=fifo:/Users/alex/work/repo/.jobs",
            &ro_policy
        ));
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod shots_home_tests {
    use super::*;

    #[test]
    fn sandbox_shots_home_creates_private_leaf_and_rejects_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let prepared = prepare_sandbox_shots_home_in(&cache, "deadbeef00112233")
            .expect("should create private shots-sandbox leaf");
        assert_eq!(
            prepared.extra_writable_root.as_ref(),
            Some(&prepared.env_path)
        );
        assert!(prepared
            .env_path
            .ends_with("shots-sandbox/deadbeef00112233"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            let parent_mode = std::fs::symlink_metadata(cache.join("shots-sandbox"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let leaf_mode = std::fs::symlink_metadata(&prepared.env_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(parent_mode, 0o700);
            assert_eq!(leaf_mode, 0o700);

            let decoy = tmp.path().join("decoy");
            std::fs::create_dir_all(&decoy).unwrap();
            let symlink_leaf = cache.join("shots-sandbox").join("1111222233334444");
            symlink(&decoy, &symlink_leaf).unwrap();
            assert!(
                prepare_sandbox_shots_home_in(&cache, "1111222233334444").is_none(),
                "symlinked leaf must be rejected"
            );

            let cache2 = tmp.path().join("cache2");
            std::fs::create_dir_all(&cache2).unwrap();
            symlink(&decoy, cache2.join("shots-sandbox")).unwrap();
            assert!(
                prepare_sandbox_shots_home_in(&cache2, "deadbeef00112233").is_none(),
                "symlinked shots-sandbox parent must be rejected"
            );
        }
    }
}

#[cfg(test)]
mod workspace_loopback_tests {
    use super::*;

    #[test]
    fn workspace_loopback_ports_fails_closed_when_own_ports_unavailable_and_excludes_core_ports() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(dir.path()).unwrap();
        let held = core
            .ports()
            .blocks
            .reserve(
                &project,
                &project,
                "feature/fail-closed",
                super::super::ports::in_use,
                |_| false,
            )
            .unwrap();

        assert!(
            workspace_loopback_ports_with_own_ports(
                &core, &project, &project, "agent-1", None, true
            ) == WorkspaceLoopbackPorts::default(),
            "missing own_ports must fail closed and admit zero loopback ports"
        );

        let core_port = held.first_port;
        let ports = workspace_loopback_ports_with_own_ports(
            &core,
            &project,
            &project,
            "agent-1",
            Some(std::collections::HashSet::from([core_port])),
            true,
        );
        assert!(
            !ports.allowed.contains(&core_port) && !ports.self_bindable.contains(&core_port),
            "core-owned port {core_port} must be excluded: {ports:?}"
        );
        assert!(
            ports.allowed.contains(&(held.first_port + 1))
                && ports.self_bindable.contains(&(held.first_port + 1)),
            "unheld checkout port should be admitted and exported as self-bindable: {ports:?}"
        );
        assert!(
            ports
                .self_bindable
                .iter()
                .all(|port| !(SANDBOX_SELF_LOOPBACK_FIRST..=SANDBOX_SELF_LOOPBACK_LAST)
                    .contains(port)),
            "worktree checkout should reuse its reserved block without opening extra 31k ports: {ports:?}"
        );
    }

    #[test]
    fn non_worktree_workspace_loopback_ports_allocates_unused_non_ephemeral_ports_and_skips_bound()
    {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(dir.path()).unwrap();

        let ports = workspace_loopback_ports_with_own_ports(
            &core,
            &project,
            &project,
            "agent-main",
            Some(std::collections::HashSet::new()),
            true,
        );
        assert_eq!(ports.self_bindable.len(), SANDBOX_SELF_LOOPBACK_COUNT);
        for port in &ports.self_bindable {
            assert!(
                (SANDBOX_SELF_LOOPBACK_FIRST..=SANDBOX_SELF_LOOPBACK_LAST).contains(port),
                "port {port} must lie in dedicated 31k self-loopback pool"
            );
            assert!(
                ports.allowed.contains(port),
                "self-bindable port {port} must also be in Seatbelt allowed list"
            );
        }

        // Re-running from the exact starting offset with the first candidate port in `core_ports`
        // forces the allocator to visit and skip it, advancing `next_offset` past the last pick.
        let empty = std::collections::HashSet::new();
        let (baseline, baseline_next) = allocate_unused_self_loopback_ports_from(
            0,
            &empty,
            &empty,
            SANDBOX_SELF_LOOPBACK_COUNT,
        );
        assert_eq!(baseline.len(), SANDBOX_SELF_LOOPBACK_COUNT);
        let first_offset = baseline[0] - SANDBOX_SELF_LOOPBACK_FIRST;
        let span = SANDBOX_SELF_LOOPBACK_LAST - SANDBOX_SELF_LOOPBACK_FIRST + 1;

        let core_set = std::collections::HashSet::from([baseline[0]]);
        let (after_core, next_after_core) = allocate_unused_self_loopback_ports_from(
            first_offset,
            &core_set,
            &empty,
            SANDBOX_SELF_LOOPBACK_COUNT,
        );
        assert_eq!(after_core.len(), SANDBOX_SELF_LOOPBACK_COUNT);
        assert!(
            !after_core.contains(&baseline[0]),
            "core_ports candidate {} must be skipped: {after_core:?}",
            baseline[0]
        );
        let expected_after_core_next =
            (*after_core.last().unwrap() - SANDBOX_SELF_LOOPBACK_FIRST + 1) % span;
        assert_eq!(next_after_core, expected_after_core_next);
        assert_ne!(
            next_after_core, baseline_next,
            "cursor must advance past skipped port instead of fixed step"
        );

        // Live bound listener at the exact starting offset must also be visited and skipped.
        let bound = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, baseline[0]))
            .unwrap_or_else(|_| {
                std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, after_core[0]))
                    .expect("bind candidate port in 31k self-loopback range")
            });
        let bound_port = bound.local_addr().unwrap().port();
        let bound_offset = bound_port - SANDBOX_SELF_LOOPBACK_FIRST;
        let (after_bind, next_after_bind) = allocate_unused_self_loopback_ports_from(
            bound_offset,
            &empty,
            &empty,
            SANDBOX_SELF_LOOPBACK_COUNT,
        );
        assert_eq!(after_bind.len(), SANDBOX_SELF_LOOPBACK_COUNT);
        assert!(
            !after_bind.contains(&bound_port),
            "bound port {bound_port} must be visited and skipped: {after_bind:?}"
        );
        let expected_after_bind_next =
            (*after_bind.last().unwrap() - SANDBOX_SELF_LOOPBACK_FIRST + 1) % span;
        assert_eq!(next_after_bind, expected_after_bind_next);

        // Sequential global allocator calls must advance past skipped ports with zero overlap.
        let first_batch =
            allocate_unused_self_loopback_ports(&empty, &empty, SANDBOX_SELF_LOOPBACK_COUNT);
        let second_batch =
            allocate_unused_self_loopback_ports(&empty, &empty, SANDBOX_SELF_LOOPBACK_COUNT);
        assert_eq!(first_batch.len(), SANDBOX_SELF_LOOPBACK_COUNT);
        assert_eq!(second_batch.len(), SANDBOX_SELF_LOOPBACK_COUNT);
        assert!(
            first_batch.iter().all(|port| !second_batch.contains(port)),
            "sequential self-loopback allocations must be disjoint: {first_batch:?} vs {second_batch:?}"
        );
        drop(bound);
    }

    #[test]
    fn scoped_pty_containment_only_enabled_for_non_external_chat_workspace_write() {
        let clean = super::super::space::taint::TaintState::default();
        let private = super::super::space::taint::TaintState {
            read_private: true,
            ..Default::default()
        };
        let ext_chat = super::super::space::taint::TaintState {
            external_chat: Some(super::super::space::taint::ExternalChatTaint {
                scope: super::super::space::taint::ExternalTaintScope::SameOrg,
                org_id: "org-test".into(),
                project_scope: "/workspace".into(),
                bound_folder: "/workspace".into(),
                thread_id: "thread-1".into(),
                peer_member: "peer@example".into(),
                marked_at: 1,
                permanent: true,
                trust_level: None,
            }),
            ..Default::default()
        };

        assert!(allow_scoped_pty_for_containment(
            sikemux_sandbox::SandboxMode::WorkspaceWrite,
            &clean
        ));
        assert!(allow_scoped_pty_for_containment(
            sikemux_sandbox::SandboxMode::WorkspaceWrite,
            &private
        ));
        assert!(!allow_scoped_pty_for_containment(
            sikemux_sandbox::SandboxMode::WorkspaceWrite,
            &ext_chat
        ));
        assert!(!allow_scoped_pty_for_containment(
            sikemux_sandbox::SandboxMode::ReadOnly,
            &clean
        ));
        assert!(!allow_scoped_pty_for_containment(
            sikemux_sandbox::SandboxMode::Off,
            &clean
        ));
    }
}

#[cfg(test)]
mod reopen_account_tests {
    use super::*;
    use crate::agent_accounts::{Book, Profile};
    use crate::server::names::Starting;
    use crate::server::workspace::{
        add_project, close_agent, AddProjectParams, AddProjectParamsExt, Launcher,
    };

    #[tokio::test]
    async fn prefer_ran_launcher_restores_closed_agents_account_over_recent_selected() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(dir.path()).unwrap();
        let project = add_project(&core, AddProjectParams::at(proj.clone()))
            .await
            .unwrap();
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
                    config_path: Some(proj.join("acct2").to_string_lossy().into_owned()),
                    environment_keys: Vec::new(),
                }],
                selected,
                smart: true,
                projects: BTreeMap::new(),
            })
            .unwrap();
        core.workspaces().set_launchers(vec![
            Launcher {
                id: "antigravity:builtin-antigravity".into(),
                label: "Antigravity".into(),
                agent: AgentSpec::new("antigravity"),
                permission_mode: PermissionMode::Bypass,
                status: None,
                program: Some("/usr/bin/true".into()),
            },
            Launcher {
                id: "antigravity:profile-1a212e8b79d".into(),
                label: "Antigravity".into(),
                agent: AgentSpec {
                    config_path: Some(proj.join("acct2").to_string_lossy().into_owned()),
                    ..AgentSpec::new("antigravity")
                },
                permission_mode: PermissionMode::Bypass,
                status: None,
                program: Some("/usr/bin/true".into()),
            },
        ]);

        let mut agent = new_agent(
            "agent-fugo".into(),
            "antigravity".into(),
            project.id.clone(),
            proj.clone(),
            PermissionMode::Bypass,
        );
        agent.profile_id = Some("builtin-antigravity".into());
        agent.resume_id = Some("sess-fugo".into());
        core.workspaces().put_agent(agent).unwrap();
        core.names().give(
            Starting {
                agent_id: "agent-fugo",
                project: proj.to_string_lossy().into_owned(),
                provider: Some("antigravity"),
                resume_id: Some("sess-fugo"),
            },
            core.open_agents(),
        );
        core.names().note_session("agent-fugo", "sess-fugo");

        // Close without a prior settle_names call: close() must flush profile_id before
        // settling names so ran_session retains builtin-antigravity.
        close_agent(&core, "agent-fugo".into()).unwrap();
        let ran = core.names().ran_session("agent-fugo").expect("ran session");
        assert_eq!(ran.profile.as_deref(), Some("builtin-antigravity"));

        // ResumeChoice/SessionChoice built from Recent carries the selected account;
        // prefer_ran_launcher must restore the agent's recorded account.
        let mut choice = ChatChoice {
            launcher: "antigravity:profile-1a212e8b79d".into(),
            project: project.id,
            permission_mode: None,
            model: None,
            effort: None,
            resume_id: Some("sess-fugo".into()),
            cwd: None,
            title: None,
            terminal: false,
        };
        prefer_ran_launcher(&core, &mut choice);
        assert_eq!(choice.launcher, "antigravity:builtin-antigravity");
    }

    #[tokio::test]
    async fn take_up_again_prefers_moved_closed_agent_profile_over_stale_ran_profile() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(dir.path()).unwrap();
        let project = add_project(&core, AddProjectParams::at(proj.clone()))
            .await
            .unwrap();
        let mut selected = BTreeMap::new();
        selected.insert("claude".into(), "builtin-claude".into());
        core.workspaces()
            .set_accounts(Book {
                profiles: vec![Profile {
                    id: "profile-moved".into(),
                    name: "Claude Moved".into(),
                    provider: "claude".into(),
                    accent: "#d97757".into(),
                    executable_path: None,
                    config_path: Some(proj.join("moved").to_string_lossy().into_owned()),
                    environment_keys: Vec::new(),
                }],
                selected,
                smart: true,
                projects: BTreeMap::new(),
            })
            .unwrap();
        core.workspaces().set_launchers(vec![
            Launcher {
                id: "claude:builtin-claude".into(),
                label: "Claude".into(),
                agent: AgentSpec::new("claude"),
                permission_mode: PermissionMode::Bypass,
                status: None,
                program: Some("/usr/bin/true".into()),
            },
            Launcher {
                id: "claude:profile-moved".into(),
                label: "Claude Moved".into(),
                agent: AgentSpec {
                    config_path: Some(proj.join("moved").to_string_lossy().into_owned()),
                    ..AgentSpec::new("claude")
                },
                permission_mode: PermissionMode::Bypass,
                status: None,
                program: Some("/usr/bin/true".into()),
            },
        ]);

        let mut agent = new_agent(
            "agent-moved".into(),
            "claude".into(),
            project.id.clone(),
            proj.clone(),
            PermissionMode::Bypass,
        );
        agent.profile_id = Some("builtin-claude".into());
        agent.resume_id = Some("sess-moved".into());
        core.workspaces().put_agent(agent).unwrap();
        core.names().give(
            Starting {
                agent_id: "agent-moved",
                project: proj.to_string_lossy().into_owned(),
                provider: Some("claude"),
                resume_id: Some("sess-moved"),
            },
            core.open_agents(),
        );
        core.names().note_session("agent-moved", "sess-moved");
        core.names().note_runs(vec![(
            "agent-moved".into(),
            Some("builtin-claude".into()),
            false,
        )]);
        // Freeze the pre-move profile in names.closed, then move the agent's profile before close
        // so closed_agent carries profile-moved while ran_session still carries builtin-claude.
        core.names().settle(std::collections::HashSet::new());
        core.workspaces()
            .edit_agent("agent-moved", |agent| {
                agent.profile_id = Some("profile-moved".into());
            })
            .unwrap();
        close_agent(&core, "agent-moved".into()).unwrap();

        assert_eq!(
            core.names()
                .ran_session("agent-moved")
                .and_then(|ran| ran.profile)
                .as_deref(),
            Some("builtin-claude")
        );
        assert_eq!(
            core.workspaces()
                .closed_agent("agent-moved")
                .and_then(|was| was.profile_id)
                .as_deref(),
            Some("profile-moved")
        );

        let ran = ran_for_reopen(&core, "agent-moved").unwrap();
        assert_eq!(ran.profile.as_deref(), Some("profile-moved"));
        let choice = core
            .workspaces()
            .ran_choice(&ran, None, &[], &Vec::new())
            .unwrap();
        assert_eq!(choice.launcher, "claude:profile-moved");
    }
}
