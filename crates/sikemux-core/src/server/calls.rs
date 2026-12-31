//! The core's methods a client reaches by name through `Request::Call`. A
//! device gains a method here without its native code changing, so one a
//! released app calls is never removed or renamed.

use crate::server::changed::{ChangedCore, What};
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::ServerCore;
pub use sikemux_calls::params::{AgentParams, GoFirstParams, NoParams, StopBuildParams};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_wire::protocol::DeviceAccess;

use super::access::{Needs, Peer, Program, Setup};
use super::activity_log::Counted;
use super::chat::calls as chat_calls;
use super::connection::{blocking, ClientConn};
use super::workspace;
use super::{
    agent_accounts, agent_sign_in, attachments, board, edits, goals, inbox, lsp, memory, messages,
    model_providers, names, person_calls, plugins, questions, remote, saved, saved_sessions, share,
    skill_library, who_wrote, Core, CoreError, CoreResult,
};

/// The app is there to sign this host in, or an account already owns it.
fn signed(setup: Setup) -> bool {
    setup.app_signed || setup.signed_in
}

/// What one row of the table says about its method: what a paired device needs, which
/// programs on this host may call it, whether it signs for the person, and whether its use
/// goes in the usage report.
#[derive(Clone, Copy)]
pub(crate) struct Row {
    pub needs: Needs,
    pub program: Program,
    /// What it signs for the person, in the core's own words; none when it signs nothing.
    pub signs: Option<&'static str>,
    pub counted: Counted,
}

impl Row {
    pub(super) const fn of(needs: Needs) -> Self {
        Self {
            needs,
            program: Program::App,
            signs: None,
            counted: Counted::No,
        }
    }

    /// Only a connection that may sign for the person calls it, saying yes to `what`.
    pub(super) const fn signs(self, what: &'static str) -> Self {
        Self {
            signs: Some(what),
            ..self
        }
    }

    /// Any program on this host may call it, rather than only Sikemux's own window or notch.
    pub(super) const fn any_program(self) -> Self {
        Self {
            program: Program::Anyone,
            ..self
        }
    }

    /// A program other than the app may call it until this host is set up as far as
    /// `done` asks, as `sikemux login` does on a host with no window.
    pub(super) const fn until(self, done: fn(Setup) -> bool) -> Self {
        Self {
            program: Program::AppWhen(done),
            ..self
        }
    }

    pub(super) const fn counted(self) -> Self {
        Self {
            counted: Counted::Yes,
            ..self
        }
    }

    /// Counted under the name its params give in `field`.
    const fn counted_by(self, field: &'static str) -> Self {
        Self {
            counted: Counted::ByField(field),
            ..self
        }
    }

    /// Counted unless its params set `field`.
    const fn counted_unless(self, field: &'static str) -> Self {
        Self {
            counted: Counted::Unless(field),
            ..self
        }
    }
}

/// Each method once: its [`Row`] and what it runs. A method whose params and answer are
/// named, as `"m" Marker (Params) -> Answer`, runs on its params read as that type and
/// answers that type, which clients are generated to call it with, and is `call::Marker` to
/// a client in Rust. A method whose marker and types sikemux-calls declares is named there,
/// as `"m" = Marker`. The `git.*` methods have the same rows in `git.rs`.
macro_rules! calls {
    ($core:ident, $client:ident, $method:ident, $params:ident;
     $($name:literal $(= $moved:ident)? $($marker:ident ($takes:ty) -> $gives:ty)?: $needs:ident $(, $flag:ident $(($arg:expr))?)* => $run:expr,)*) => {
        /// The methods that name their params and answer, one type each, for a client
        /// in Rust to call them typed.
        pub mod call {
            pub use sikemux_calls::Call;
            $($(pub use sikemux_calls::call::$moved;)?)*

            $($(pub struct $marker;)?)*
        }

        $($(
            impl call::Call for call::$marker {
                const METHOD: &'static str = $name;
                type Params = $takes;
                type Answer = $gives;
            }
        )?)*

        /// A method no row names goes no further than the app, which is told it is unknown.
        pub(crate) fn row(method: &str) -> Row {
            match method {
                $($name => Row::of(Needs::$needs) $(.$flag($($arg)?))*,)*
                method => super::git::row(method).unwrap_or(Row::of(Needs::NoDevice)),
            }
        }

        pub(crate) async fn call(
            $core: Arc<Core>,
            $client: &Arc<ClientConn>,
            $method: &str,
            $params: Value,
        ) -> CoreResult<Value> {
            if let Some(what) = row($method).signs {
                sign_peer(&$core, &$client.peer, what).await?;
            }
            let (there, here) = super::hosts::route::elsewhere(&$core, $method, $params);
            let mut answered = Value::Null;
            for (host, params) in there {
                answered = super::hosts::route::act(&$core, &host, $method, params).await?;
            }
            let Some($params) = here else {
                return Ok(answered);
            };
            if let Some(answered) = record_elsewhere(&$core, $client, $method, &$params).await {
                return answered;
            }
            // Each method's future lives on the heap behind one trait object, so `call` stays a
            // single-state dispatcher instead of one 300-variant async state machine.
            let future: std::pin::Pin<
                Box<dyn std::future::Future<Output = CoreResult<Value>> + Send + '_>,
            > = match $method {
                $($name => Box::pin(async move { calls!(@run $params, $run $(, $takes, $gives)? $(, <call::$moved as call::Call>::Params, <call::$moved as call::Call>::Answer)?) }),)*
                method => Box::pin(async move { super::git::call(&$core, &$client.peer, method, $params).await }),
            };
            future.await
        }
    };
    (@run $params:ident, $run:expr) => { $run };
    (@run $params:ident, $run:expr, $takes:ty, $gives:ty) => {{
        #[allow(unused_variables)]
        let $params: $takes = parse($params)?;
        let gives: $gives = $run;
        answer(gives)
    }};
}

calls! { core, client, method, params;
    "chatFile" = ChatFile: Watch, any_program => attachments::chat_file(&core, &client.peer, params).await?,
    "keepPasted" = KeepPasted: Full => attachments::keep_pasted(&core, params).await?,
    "page" = ReadPage: Watch, any_program => super::harness::read_page(&core, params).await?,
    "pageAsset" = ReadPageAsset: Watch, any_program => super::harness::read_page_asset(&core, params).await?,
    "pageVersions" = PageVersions: Watch, any_program => super::harness::page_versions(&core, params).await?,
    "pages" = ListPages: Watch => super::harness::library(&core, params).await?,
    "pinPage" = PinPage: Owner => super::harness::pin_page(&core, params).await?,
    "sharePage" = SharePage: Owner, signs("Share a page through a link."), counted => super::harness::share_page_for_peer(&core, &client.peer, params).await?,
    "stopPageShare" = StopPageShare: Owner => super::harness::stop_page_share(&core, params).await?,
    "deliverableInfo" = DeliverableInfo: Watch, any_program => super::harness::deliverable_info(&core, params).await?,
    "shareDeliverable" = ShareDeliverable: Owner, signs("Share files through a public link."), counted => super::harness::share_deliverable_for_peer(&core, &client.peer, params).await?,
    "stopDeliverableShare" = StopDeliverableShare: Owner => super::harness::stop_deliverable_share(&core, params).await?,
    "deliverableShares" = DeliverableShares: Watch => super::harness::deliverable_shares(&core, params).await?,
    "mcpApp" = ReadMcpApp: Watch, any_program => super::mcp_apps::read(&core, params).await?,
    "mcpAppRequest" = McpAppRequest: Full => super::mcp_apps::request(&core, params).await?,
    "nameAgent": NoDevice => answer(names::name_agent(&core, parse(params)?).await?),
    "appDeviceKey": NoDevice => answer(super::account::devices::app_device_key(parse(params)?).await?),
    "renameAgent" = RenameAgent: Full, counted => names::rename_agent(&core, params).await?,
    "hireAgent" = HireAgent: Full, counted => super::hire::hire(&core, params, None).await?,
    "startSideChat" = StartSideChat: Full, counted => super::chat::side::start(&core, params).await?,
    "promptChat" = PromptChat: Full => chat_calls::prompt_chat(&core, params).await?,
    "onScreen" = OnScreen: Full => super::seen::on_screen(&core, client, params.agent_ids, params.focused, false),
    "closedAgents" = ClosedAgents: Full => names::closed_agents(&core, params).await?,
    "agentNames": Watch, any_program => answer(names::agent_names(&core).await?),
    "agentCatalog" = AgentCatalog: Watch, any_program => super::catalog::view(),
    "agentNameTheme" = AgentNameTheme: Full => names::name_theme(&core),
    "setAgentNameTheme" = SetAgentNameTheme: Owner, counted => names::set_name_theme(&core, params),
    "stopBuild" = StopBuild: Owner => core.line().stop(&core, params.id).map_err(CoreError::from)?,
    "goFirst" = GoFirst: Owner => core.line().go_first(&core, params.id).map_err(CoreError::from)?,
    "askSaid" = AskSaid: Watch => super::now::asks::said(&core, &params.project, params.id),
    "stopChatIfIdle": NoDevice => answer(json!({ "stopped": super::lifecycle::sleep(&core, &parse::<AgentParams>(params)?.agent_id) })),
    "registerHeadlessBrowser" = RegisterHeadlessBrowser: NoDevice => {
        core.window().register_headless_browser(client.clone());
    },
    "switchAgentView" = SwitchAgentView: Owner => super::agent_view::switch(&core, params).await?,
    "sleepAgent" = SleepAgent: Owner, counted => super::lifecycle::sleep_agent(&core, &params.agent_id)?,
    "sleepIdleChats" = SleepIdleChats: NoDevice => json!({ "slept": super::lifecycle::sleep_idle(&core) }),
    "commandUsed" = CommandUsed: NoDevice => core.activity_log().command_used(&params.id),
    "composing" = Composing: Owner => super::lifecycle::began_writing(&core, client.id, &params.agent_id),
    "readModels" = ReadModels: Watch => super::chat::read_models(&core, &params.agent_id),
    "startChat" = StartChat: Full, counted => {
        super::launching::start_asked(&core, params).await?
    },
    "resumeSession" = ResumeSession: Full, counted => super::launching::resume_session(&core, params).await?,
    "reopenAgent" = ReopenAgent: Full, counted => super::launching::person_reopens(&core, params.agent_id).await?,
    "openChief" = OpenChief: Full, counted => super::chief::open(&core, params).await?,
    "openSpaceChief" = OpenSpaceChief: Full, counted => super::chief::open_space(&core, params).await?,
    "ensureSpaceHome" = EnsureSpaceHome: Full, counted => super::chief::ensure_space_home(&core, params)?,
    "takeOverChief" = TakeOverChief: Full, counted => super::hosts::rehome::take_over_here(&core, params).await?,
    "handOff" = HandOff: Full, counted => super::chat::handoff::hand_off(&core, params).await?,
    "dropHandoff" = DropHandoff: Full => super::chat::handoff::drop_handoff(&core, params)?,
    "createBaton" = CreateBaton: Full, counted => super::batons::create_baton(&core, params).await?,
    "listBatons" = ListBatons: Watch, any_program => super::batons::list_batons(&core, params)?,
    "resumeBaton" = ResumeBaton: Full, counted => super::batons::resume_baton(&core, params).await?,
    "deleteBaton" = DeleteBaton: Full => super::batons::delete_baton(&core, params)?,
    "keepHistory" = KeepHistory: Full => super::chat::cap::keep_history(&core, params)?,
    "rotationBrief" = RotationBrief: Watch => super::chat::rotation::read(&core, params)?,
    "activitySummary" = ActivitySummary: Watch, any_program => super::activity_log::summary_for(&core, params).await?,
    "setActivityPrice" = SetActivityPrice: Owner => super::activity_log::set_price_for(&core, params)?,
    "steerQueued" = SteerQueued: Full, counted => {
        super::chat::queue::steer(&core, &params.agent_id, params.ids, params.message).await?
    },
    "editMessage" = EditMessage: Full, counted => chat_calls::edit_message(&core, params).await?,
    "chatPage" = ChatPage: Watch, any_program => {
        let reading = core.clone();
        blocking(move || super::chat::page(&reading, params)).await?
    },
    "chatFind" = ChatFind: Watch, any_program, counted_unless("countOnly") => {
        let (reading, client) = (core.clone(), client.id);
        blocking(move || super::chat::find(&reading, client, params)).await?
    },
    "chatToolDetail" = ChatToolDetail: Watch, any_program => {
        super::chat::tool_detail(&core, &params.agent_id, &params.tool_call_id)?
    },
    "sendGuestMessage" = SendGuestMessage: Full, counted => share::send_guest(&core, params).await?,
    "dismissSignIn" = DismissSignIn: Full => super::sign_in_asks::dismiss(&core, &params),
    "syncSignInHarness" = SyncSignInHarness: Owner => super::sign_in_asks::sync_harness(&core, params).await?,
    "dismissGuestMessage" = DismissGuestMessage: Full => share::dismiss_guest(&core, params),
    "chatLeftOut" = ChatLeftOut: Watch, counted => {
        let reading = core.clone();
        blocking(move || super::chat::left_out(&reading, &params.agent_id, &params.message_id)).await?
    },
    "dropQueued" = DropQueued: Full => {
        super::chat::queue::remove(&core, &params.agent_id, &params.ids)?
    },
    "agentSessions" = AgentSessions: Full, any_program => {
        saved::call(&core, params).await?
    },
    "workspace": Watch, any_program => answer(core.workspace_view_standing()),
    "agentManifests": NoDevice, any_program => answer(core.manifest_report()),
    "reloadAgentManifests": NoDevice => {
        answer(blocking(move || core.reload_manifests()).await?)
    },
    "configureAgentManifests": NoDevice => {
        let ManifestFolder { manifest_dir } = parse(params)?;
        answer(blocking(move || core.configure_manifests(manifest_dir)).await?)
    },
    "explainAgentDetection": NoDevice, any_program => {
        answer(super::agent::explain_of(core, parse::<AgentParams>(params)?.agent_id).await?)
    },
    "trustReport": NoDevice, any_program => answer(super::trust::report()?),
    "browserMeshStatus": NoDevice, any_program => answer(super::hosts::browser_mesh::status_json(&core)),
    "headlessBrowserStatus": NoDevice, any_program => answer(core.headless_browser().status_json(&core)),
    "headlessBrowserRestart": NoDevice, any_program => answer(core.headless_browser().restart(&core).await?),
    "updateStatus" = UpdateStatus: Watch, any_program => core.updates().status(),
    "updateCheck" = UpdateCheck: Owner => super::updates::check(&core).await?,
    "updateInstall" = UpdateInstall: Owner, counted => super::updates::install(&core, params)?,
    "updateApply" = UpdateApply: Owner => super::updates::apply(&core).await?,
    "updateHost": NoDevice, any_program => answer(super::updates::update_host(&core).await?),
    "setHostUpdates" = SetHostUpdates: Owner => super::updates::set_automatic(&core, params).await?,
    "runCustomCommand" = RunCustomCommand: Owner, counted => super::custom_command::run_custom(&core, params).await?,
    "addProject" = AddProject: Owner => {
        let added = workspace::add_project(&core, params).await?;
        super::org_catalog::sync::wake_local_reconcile(&core);
        added
    },
    "newProject" = NewProject: Owner, counted => super::new_project::create(&core, params).await?,
    "cloneProject" = CloneProject: Owner, counted => super::new_project::clone(&core, params).await?,
    "removeProject" = RemoveProject: Owner => workspace::remove_project(&core, params)?,
    "updateProject" = UpdateProject: Owner => {
        let space_changed = params.patch.contains_key("space");
        let name_changed = params.patch.contains_key("name");
        let updated = workspace::update_project(&core, params)?;
        if space_changed {
            super::memory::rekey(&core, &[]);
        }
        if name_changed {
            if let Some(link) = updated
                .org_project
                .as_ref()
                .filter(|link| link.is_active() && link.can_manage)
            {
                super::org_catalog::sync_project_name(
                    core.clone(),
                    link.org_id.clone(),
                    link.org_project_id.clone(),
                    updated.name.clone(),
                );
            }
        }
        updated
    },
    "moveProject" = MoveProject: Owner => workspace::move_project(&core, params)?,
    "renameProject" = RenameProject: Owner, counted => super::rename_project::rename(&core, params).await?,
    "previewMergeProjects" = PreviewMergeProjects: Owner => super::merge_projects::preview(&core, &params),
    "mergeProjects" = MergeProjects: Owner, counted => super::merge_projects::merge(&core, params).await?,
    "undoProjectMerge" = UndoProjectMerge: Owner, counted => super::merge_projects::undo(&core, params).await?,
    "projectRepos" = ProjectRepos: Watch, any_program => workspace::project_repos(&core, params)?,
    "attachProjectRepo" = AttachProjectRepo: Owner, counted => {
        let attached = workspace::attach_project_repo(&core, params).await?;
        super::org_catalog::sync::wake_local_reconcile(&core);
        attached
    },
    "detachProjectRepo" = DetachProjectRepo: Owner, counted => workspace::detach_project_repo(&core, params)?,
    "setPrimaryProjectRepo" = SetPrimaryProjectRepo: Owner, counted => workspace::set_primary_project_repo(&core, params)?,
    "attachProjectFolder" = AttachProjectFolder: Owner, counted => workspace::attach_project_folder(&core, params).await?,
    "detachProjectFolder" = DetachProjectFolder: Owner, counted => workspace::detach_project_folder(&core, params)?,
    "setSpaces" = SetSpaces: Owner, counted => {
        workspace::set_spaces(&core, params)?;
        super::org_spaces::link(&core);
        super::memory::rekey(&core, &[]);
    },
    "setPinnedChats" = SetPinnedChats: Owner => workspace::set_pinned_chats(&core, params)?,
    "pinChat" = PinChat: Owner, counted => workspace::pin_chat(&core, params)?,
    "snoozeAgents" = SnoozeAgents: Full, counted => super::settling::snooze(&core, params)?,
    "snoozePresets" = SnoozePresets: Full => super::settling::presets(),
    "askSnoozePresets" = AskSnoozePresets: Full => super::settling::ask_presets(),
    "settleAgents" = SettleAgents: Full, counted => super::settling::settle(&core, params)?,
    "recentChats" = RecentChats: Watch => super::chat_search::recent_chats(&core, params).await?,
    "setAgentDefaults" = SetAgentDefaults: Owner => workspace::set_defaults(&core, params).await?,
    "createAgent": Owner, counted => answer(workspace::create_agent(&core, parse(params)?)?),
    "updateAgent" = UpdateAgent: Owner => {
        let mode_changed = params.patch.permission_mode;
        if let Some(mode) = mode_changed {
            let mut decision =
                super::yolo_policy::enforce_mode_switch(&core, &params.agent_id, mode);
            if !decision.is_allowed()
                && super::yolo_policy::needs_on_demand_refresh_for_agent(&core, &params.agent_id)
            {
                super::yolo_policy::refresh_if_expired_for_agent(&core, &params.agent_id).await;
                decision = super::yolo_policy::enforce_mode_switch(&core, &params.agent_id, mode);
            }
            if let sikemux_drivers::policy::YoloDecision::Denied { reason } = decision {
                return Err(CoreError::from(reason));
            }
        }
        let updated = workspace::update_agent(&core, params)?;
        if mode_changed.is_some() {
            core.changed(What::ViewNow);
        }
        updated
    },
    "moveAgentToProject" = MoveAgentToProject: Owner, counted => super::move_agent::move_agent(&core, params).await?,
    "moveAgentToFolder" = MoveAgentToFolder: Owner => super::move_agent::move_to_folder(&core, params).await?,
    "closeAgents" = CloseAgents: Owner => {
        workspace::close_agents(&core, params)?;
        core.changed(What::ViewNow);
    },
    "closeChat" = CloseChat: Full => {
        workspace::close_agent(&core, params.agent_id)?;
        core.changed(What::ViewNow);
    },
    "createAgentWorktree" = CreateAgentWorktree: Owner, counted => {
        super::worktree::agent::for_agent(&core, params).await?
    },
    "agentReview" = AgentReview: Watch, counted => super::worktree::removal::review(&core, params).await?,
    "worktreeRemoval" = WorktreeRemoval: Owner => super::worktree::removal::removal(&core, params).await?,
    "removeAgentWorktree" = RemoveAgentWorktree: Owner, counted => super::worktree::removal::remove(&core, params).await?,
    "syncAllWorktrees" = SyncAllWorktrees: Owner, counted => {
        let result = super::worktree::sync_all::sync_all(&core, params).await?;
        super::swarm_safety::record_sync_result(&core, &result);
        result
    },
    "checkout" = Checkout: Watch => super::ports::checkout::checkout(&core, params).await?,
    "renameRecent" = RenameRecent: Owner => saved_sessions::rename_recent(&core, params).await?,
    "deleteRecent" = DeleteRecent: Owner => saved_sessions::delete_recent(&core, params).await?,
    "skillsOverview" = SkillsOverview: Full, any_program => skill_library::overview(&core).await?,
    "skillsAdded" = SkillsAdded: Full, any_program => skill_library::added(&core).await?,
    "createSkill" = CreateSkill: Owner, counted => skill_library::create(&core, params).await?,
    "installSkill" = InstallSkill: Owner, counted => skill_library::install(&core, params).await?,
    "removeSkill" = RemoveSkill: Owner => skill_library::remove(&core, params).await?,
    "adoptSkill" = AdoptSkill: Owner, counted => skill_library::adopt(&core, params).await?,
    "agentSignIns" = AgentSignIns: Full, any_program => agent_sign_in::pages(),
    "agentSignIn" = AgentSignIn: Owner, counted => agent_sign_in::sign_in(&core, params).await?,
    "moveChatAfterSignIn" = MoveChatAfterSignIn: Full => agent_sign_in::move_after_sign_in(&core, params)?,
    "signInLauncher" = SignInLauncher: Owner => agent_sign_in::sign_in_launcher(&core, params).await?,
    "agentSignInCode" = AgentSignInCode: Owner => agent_sign_in::sign_in_code(params).await?,
    "relaySignInCallback" = RelaySignInCallback: Owner => agent_sign_in::relay_callback(params).await?,
    "cancelAgentSignIn" = CancelAgentSignIn: Owner => agent_sign_in::cancel(params),
    "agentSignOut" = AgentSignOut: Owner => agent_sign_in::sign_out(params).await?,
    "modelProviders" = ModelProviders: Full, any_program => model_providers::list(&core).await?,
    "modelRoutes" = ModelRoutes: Full, any_program => model_providers::routes(&core, params).await?,
    "modelHelper" = ModelHelper: Full, any_program => model_providers::helper(&core).await?,
    "modelProviderCheck" = ModelProviderCheck: Owner => model_providers::check(&core, params).await?,
    "modelProviderConnect" = ModelProviderConnect: Owner, counted => model_providers::connect(&core, params).await?,
    "modelProviderDisconnect" = ModelProviderDisconnect: Owner => model_providers::disconnect(&core, params).await?,
    "modelProviderRead" = ModelProviderRead: Owner => model_providers::read(&core, params).await?,
    "modelProviderAdd" = ModelProviderAdd: Owner => model_providers::add(&core, params).await?,
    "modelProviderRemove" = ModelProviderRemove: Owner => model_providers::remove(&core, params).await?,
    "customAgentAdd" = CustomAgentAdd: Owner => agent_accounts::add_custom(&core, params).await?,
    "customAgentRemove" = CustomAgentRemove: Owner => agent_accounts::remove_custom(&core, params).await?,
    "setModelHelper" = SetModelHelper: Owner => model_providers::set_helper(&core, params).await?,
    "agentAccounts" = AgentAccounts: Full, any_program => core.workspaces().accounts().unwrap_or_default().with_built_ins(),
    "agentStatus": Full, any_program => answer(agent_accounts::status(&core, parse(params)?).await?),
    "installedAgents": Full, any_program => answer(agent_accounts::installed(&core).await?),
    "firstRunStep" = FirstRunStep: Full => super::usage::reach(&core, params),
    "agentSetup" = AgentSetup: Full, any_program => agent_accounts::setup(&core).await?,
    "updateAgents" = UpdateAgents: Full, any_program => super::agent_updates::update(&core, params).await?,
    "installAgent" = InstallAgent: Owner, counted => super::agent_updates::install(&core, params).await?,
    "agentAvailability" = AgentAvailability: Full, any_program => {
        agent_accounts::availability(&core, params).await?
    },
    "agentAccountStatus" = AgentAccountStatus: Full, any_program => {
        agent_accounts::account_status(&core, params).await?
    },
    "agentUsage": Full, any_program => answer(agent_accounts::usage(&core, parse(params)?).await?),
    "agentUsages" = AgentUsages: Watch, any_program => agent_accounts::usages(&core).await,
    "readAgentUsages" = ReadAgentUsages: Full, any_program => agent_accounts::read_usages(&core).await,
    "useAgentReset" = UseAgentReset: Full, counted => agent_accounts::use_reset(&core, params).await?,
    "openTab" = OpenTab: Full => super::layout::open_tab(&core, params)?,
    "keepTab" = KeepTab: Full => super::layout::keep_tab(&core, params)?,
    "closeTab" = CloseTab: Full => super::layout::close_tab(&core, params)?,
    "activateTab" = ActivateTab: Full => super::layout::activate_tab(&core, params)?,
    "moveTab" = MoveTab: Full => super::layout::move_tab(&core, params)?,
    "closeTabs" = CloseTabs: Full => super::layout::close_tabs(&core, params)?,
    "renameTab" = RenameTab: Full => super::layout::rename_tab(&core, params)?,
    "duplicateTab" = DuplicateTab: Full, counted => super::layout::duplicate_tab(&core, params).await?,
    "activateProject" = ActivateProject: Full => super::layout::activate_project(&core, params)?,
    "openPaths" = OpenPaths: Owner => super::layout::open_paths(&core, params).await?,
    "chooseHost" = ChooseHost: Full => super::layout::choose_host(&core, params)?,
    "splitPane" = SplitPane: Full, counted_unless("keepFront") => super::layout::split_pane(&core, params)?,
    "closePane" = ClosePane: Full => super::layout::close_pane(&core, params)?,
    "separatePane" = SeparatePane: Full, counted => super::layout::separate_pane(&core, params)?,
    "movePane" = MovePane: Full, counted => super::layout::move_pane(&core, params)?,
    "openDeskMod" = OpenDeskMod: Full, counted => super::layout::open_desk_mod(&core, params)?,
    "closeDeskMod" = CloseDeskMod: Full => super::layout::close_desk_mod(&core, params)?,
    "openDeskTerminal" = OpenDeskTerminal: Full, counted => super::layout::open_desk_terminal(&core, params).await?,
    "closeDeskTerminal" = CloseDeskTerminal: Full => super::layout::close_desk_terminal(&core, params)?,
    "resizeSplit" = ResizeSplit: Full => super::layout::resize_split(&core, params)?,
    "account": Watch => {
        let server = match &client.peer {
            Peer::Device { server_id, .. } => core
                .servers()
                .for_peer(server_id)
                .ok_or_else(|| CoreError::from(super::access::UNPAIRED))?,
            _ => core.servers().personal_default(),
        };
        answer(server.account.shown())
    },
    "remoteImage" = RemoteImage: Watch => super::remote_image::fetch(core.remote_images(), params).await?,
    "accountPicture" = AccountPicture: Watch => super::account::picture(&core, &params.hash).await,
    "orgLogo" = OrgLogo: Watch => super::account::org_logo(&core, &params.logo).await,
    "accountSignInByCode" = AccountSignInByCode: NoDevice, until(signed), signs("Sign this computer in to your Sikemux account.") => super::account::sign_in_by_code(&core, client.peer.clone()).await?,
    "accountSignInFinish" = AccountSignInFinish: NoDevice, until(signed) => {
        let info = super::account::sign_in_finished(&core).await?;
        let primary_id = core.servers().primary().server_id.clone();
        core.org_catalog_sync().clear_etags_for_server(&primary_id);
        super::triggers::push_reminders::sync_all_active_for_server_async(&core, Some(&primary_id));
        info
    },
    "accountSignOut" = AccountSignOut: NoDevice => {
        let primary_id = core.servers().primary().server_id.clone();
        let _lifecycle = core.servers().lifecycle_lock(&primary_id).lock_owned().await;
        super::account::sign_out(&core, &client.peer).await?;
        core.org_catalog_sync().clear_server(&primary_id);
        super::memory::mirror::wipe_server(&core, primary_id.as_str());
    },
    "accountBringSeat" = AccountBringSeat: NoDevice => super::account::start_seat_fold(&core).await?,
    "accountJoinOrg" = AccountJoinOrg: Owner => super::account::join_org_for_peer(&core, &client.peer, params.token, params.server).await?,
    "sshHosts" = SshHosts: Watch, any_program => {
        let reading = core.clone();
        blocking(move || Ok(super::ssh::hosts(&reading))).await?
    },
    "tailscale" = Tailscale: Watch, any_program => super::tailscale::view(&core),
    "tailscaleShares" = TailscaleShares: Watch, any_program => super::tailscale::shares_view(&core, params.unwrap_or_default()),
    "tailscaleShareStart" = TailscaleShareStart: Owner => super::tailscale::start_private(&core, params).await?,
    "tailscaleShareStop" = TailscaleShareStop: Owner => super::tailscale::stop_share(&core, params).await?,
    "tailscaleFunnelStart" = TailscaleFunnelStart: Owner, counted => super::tailscale::start_funnel(&core, params).await?,
    "tailscaleFunnelStop" = TailscaleFunnelStop: Owner => super::tailscale::stop_funnel(&core, params).await?,
    "tailscaleAcknowledgeCertLog" = TailscaleAcknowledgeCertLog: Owner => super::tailscale::acknowledge_cert_log(&core),
    "removeTrigger" = RemoveTrigger: Full => super::triggers::remove(&core, params.trigger),
    "holdTrigger" = HoldTrigger: Full => super::triggers::hold(&core, params),
    "addTrigger" = AddTrigger: Full, counted => super::triggers::add_own(&core, params).await?,
    "cancelResume" = CancelResume: Full => {
        super::chat::reset::stop(&core, &params.agent_id);
    },
    "setAgentAccounts": Owner => {
        agent_accounts::set(&core, parse(params)?).await?;
        answer(())
    },
    "addAgentAccount" = AddAgentAccount: Owner, counted => agent_accounts::add(params).await?,
    "forgetAgentStatus" = ForgetAgentStatus: Owner => agent_accounts::forget(&core, params),
    "markAgentSignedOut": Owner => {
        agent_accounts::mark_signed_out(&core, parse(params)?);
        answer(())
    },
    "saveAgentAccount" = SaveAgentAccount: Owner => agent_accounts::save(&core, params).await?,
    "removeAgentAccount" = RemoveAgentAccount: Owner => agent_accounts::remove(&core, params).await?,
    "selectAgentAccount" = SelectAgentAccount: Owner, counted => agent_accounts::select(&core, params).await?,
    "pickAgentAccount" = PickAgentAccount: Owner, counted => agent_accounts::pick(&core, params).await?,
    "undoAgentAccountPick" = UndoAgentAccountPick: Owner, counted => agent_accounts::unpick(&core, params).await?,
    "setSmartAccounts" = SetSmartAccounts: Owner, counted => {
        agent_accounts::set_smart(&core, params).await?
    },
    "setAccountInProject" = SetAccountInProject: Owner, counted => agent_accounts::set_in_project(&core, params).await?,
    "retryFailed" = RetryFailed: Full => agent_accounts::retry_failed(&core, params)?,
    "discardFailed" = DiscardFailed: Full => agent_accounts::discard_failed(&core, params)?,
    "chatAccounts" = ChatAccounts: Full => {
        agent_accounts::chat_accounts(&core, params)?
    },
    "moveChatAccount" = MoveChatAccount: Full => super::chat::move_to_account(&core, &params.agent_id, &params.account_id).await?,
    "authenticateChat" = AuthenticateChat: NoDevice => {
        super::chat::authenticate(&core, &params.agent_id, params.method_id).await?
    },
    "shareChat" = ShareChat: Owner, signs("Share a chat through a link."), counted => {
        let server = super::shares::server_for_caller_and_peer(&core, &client.peer, Some(&params.agent_id), "")?;
        share::share_chat_for_on(&core, &server, params)?
    },
    "stopShare" = StopShare: Owner => share::stop(&core, &params.id)?,
    "shares" = Shares: Full, any_program => share::list(&core),
    "pairing" = RemotePairing: Owner, any_program => remote::pairing_for_peer(&core, &client.peer)?,
    "admissions" = Admissions: Owner => remote::admissions_for_peer(&core, &client.peer)?,
    "deviceChallenge": NoDevice => answer(super::account::devices::device_challenge(&core).await?),
    "approveHostSignIn": NoDevice, signs("Let another computer sign in to your Sikemux account.") => {
        answer(super::account::devices::approve_host_sign_in(&core, parse(params)?).await?)
    },
    "deviceJoinTicket": NoDevice, signs("Let a new device join your Sikemux account.") => {
        answer(super::account::devices::device_join_ticket(&core, parse(params)?).await?)
    },
    "answerPairing" = AnswerPairing: Owner, counted => {
        signs_if(&core, client, params.allow, "Let a device pair with this computer.").await?;
        remote::answer_pairing_for_peer(&core, &client.peer, params)?
    },
    "changeDevice" = ChangeDevice: Owner => {
        signs_if(&core, client, params.access == Some(DeviceAccess::Full), "Give a paired device full use of this computer.").await?;
        remote::change_device_for_peer(&core, &client.peer, params)?
    },
    "projectFiles" = ProjectFiles: Full => {
        let project = core.workspaces().project_by_path_or_id(&params.project);
        blocking(move || match project {
            Some(project) => {
                let roots = project_indexed_roots(&project);
                super::project_files::read_roots(&roots, params.since).map_err(CoreError::from)
            }
            None => super::project_files::read(params).map_err(CoreError::from),
        })
        .await?
    },
    "projectEntries" = ProjectEntries: Full => {
        let project = core.workspaces().project_by_path_or_id(&params.project);
        blocking(move || match project {
            Some(project) => {
                let roots = project_indexed_roots(&project);
                super::project_files::entries_roots(&roots, &params.query, params.limit)
                    .map_err(CoreError::from)
            }
            None => super::project_files::entries(params).map_err(CoreError::from),
        })
        .await?
    },
    "streamCancel" = StreamCancel: Watch => core.streams().cancel(client.id, params.stream),
    "projectRoots" = ProjectRoots: Full => {
        blocking(move || super::project_roots::scan(params).map_err(CoreError::from)).await?
    },
    "resolvePath" = ResolvePath: Full => {
        blocking(move || Ok(super::project_roots::resolve(params))).await?
    },
    "foundProjects" = FoundProjects: Full => {
        workspace::launchers_known(&core).await;
        let accounts = core.workspaces().chat_accounts();
        blocking(move || Ok(crate::sessions::found_projects::found_projects(accounts, sikemux_process::clock::epoch_ms()))).await?
    },
    "sshConfigFile" = SshConfigFile: Full => blocking(|| super::ssh::config_file().map_err(CoreError::from)).await?,
    "faceStyle": Watch => answer(core.faces().style()),
    "setFaceStyle" = SetFaceStyle: Owner, counted => super::faces::set_style_shown(&core, params)?,
    "preferences" = Preferences: Watch => core.shown_preferences(),
    "mods" = Mods: Watch => super::mods::list(&core).await?,
    "modPage" = ModPage: Watch => super::mods::page(&core, params).await?,
    "modRead" = ModRead: Owner => super::mods::read(&core, client, params).await?,
    "modWrite" = ModWrite: Owner => super::mods::write(&core, client, params).await?,
    "modChanged" = ModChanged: Owner => super::mods::changed(&core, params).await?,
    "undoModChange" = UndoModChange: Owner => super::mods::undo_change(&core, params).await?,
    "dismissModChange" = DismissModChange: Owner => super::mods::dismiss_change(&core, params)?,
    "allowMod" = AllowMod: Owner => super::mods::allow(&core, params).await?,
    "setModBadge" = SetModBadge: Owner => super::mods::set_badge(&core, params).await?,
    "pinMod" = PinMod: Owner => super::mods::pin(&core, params)?,
    "turnModOff" = TurnModOff: Owner => super::mods::turn_off(&core, params)?,
    "removeMod" = RemoveMod: Owner => super::mods::remove(&core, params).await?,
    "addExampleMod" = AddExampleMod: Owner => super::mods::add_example(&core, params).await?,
    "previewRepoMod" = PreviewRepoMod: Owner => super::mods::github::preview(&core, params).await?,
    "installRepoMod" = InstallRepoMod: Owner, counted => super::mods::github::install(&core, params).await?,
    "stash" = Stash: Owner => super::stash::list(&core, &client.peer, params.unwrap_or_default()).await?,
    "stashPrompt" = StashPrompt: Owner, counted => {
        super::stash::stash_prompt(&core, &client.peer, params).await?
    },
    "seeStash" = SeeStash: Owner => super::stash::see(&core, &client.peer, params).await?,
    "stashFile" = StashFile: Owner, counted => super::stash::keep(&core, &client.peer, params).await?,
    "stashPicture" = StashPicture: Full => super::stash::picture(&core, &client.peer, params).await?,
    "attachStash" = AttachStash: Owner, counted => {
        super::stash::attach(&core, &client.peer, params).await?
    },
    "removeStash" = RemoveStash: Owner => super::stash::remove(&core, &client.peer, params).await?,
    "vault" = Vault: NoDevice => super::vault::shown::vault(&core),
    "orgVaults" = OrgVaults: NoDevice => super::vault::org::shown(&core),
    "orgModelKeyAdd" = OrgModelKeyAdd: NoDevice, counted => super::vault::org::add_model_key(&core, params).await?,
    "orgModelKeyRemove" = OrgModelKeyRemove: NoDevice => super::vault::org::remove_entry(&core, params).await?,
    "orgVaultRemake" = OrgVaultRemake: NoDevice, counted => super::vault::org::remake(&core, params).await?,
    "orgVaultLetIn" = OrgVaultLetIn: NoDevice, counted => super::vault::org::let_in(&core, params).await?,
    "org_catalog.list" = OrgCatalogList: NoDevice, any_program => super::org_catalog::list(&core, params).await?,
    "org_catalog.git_token" = OrgCatalogGitToken: NoDevice, any_program => super::org_catalog::git_token(&core, params).await?,
    "org_catalog.clone_repo" = OrgCatalogCloneRepo: NoDevice, any_program, counted => super::org_catalog::clone_repo(&core, params).await?,
    "org_catalog.break_glass" = OrgCatalogBreakGlass: NoDevice, any_program, counted => super::org_catalog::break_glass(&core, params).await?,
    "org_catalog.rbac_settings" = OrgCatalogRbacSettings: NoDevice, any_program => super::org_catalog::rbac_settings(&core, params).await?,
    "org_catalog.update_rbac_settings" = OrgCatalogUpdateRbacSettings: NoDevice, any_program, counted => super::org_catalog::update_rbac_settings(&core, params).await?,
    "org_catalog.sync" = OrgCatalogSync: NoDevice, any_program => super::org_catalog::sync_catalog(&core, params).await?,
    "org_catalog.link_repo" = OrgCatalogLinkRepo: NoDevice, any_program, counted => super::org_catalog::link_repo(&core, params).await?,
    "org_catalog.connect_project" = OrgCatalogConnectProject: NoDevice, any_program, counted => super::org_catalog::connect_project(&core, params).await?,
    "org_catalog.keep_local" = OrgCatalogKeepLocal: NoDevice, any_program, counted => super::org_catalog::keep_local_inner(&core, &params.project_id, params.disconnect).await?,
    "org_catalog.publish" = OrgCatalogPublish: NoDevice, any_program, counted => super::project_mgmt::publish_for_person(&core, params).await?,
    "org_catalog.archive" = OrgCatalogArchive: NoDevice, any_program, counted => super::org_catalog::archive(&core, params).await?,
    "org_catalog.restore" = OrgCatalogRestore: NoDevice, any_program, counted => super::org_catalog::restore(&core, params).await?,
    "org_catalog.keep_personal" = OrgCatalogKeepPersonal: NoDevice, any_program, counted => super::org_catalog::keep_personal(&core, params)?,
    "org_catalog.directory" = OrgCatalogDirectory: NoDevice, any_program => super::org_catalog::directory(&core, params).await?,
    "org_catalog.request" = OrgCatalogRequest: NoDevice, any_program, counted => super::org_catalog::request(&core, params).await?,
    "org_catalog.requests" = OrgCatalogRequests: NoDevice, any_program => super::org_catalog::requests(&core, params).await?,
    "org_catalog.cancel_request" = OrgCatalogCancelRequest: NoDevice, any_program, counted => super::org_catalog::cancel_request(&core, params).await?,
    "org_catalog.scan_and_link" = OrgCatalogScanAndLink: NoDevice, any_program, counted => super::org_catalog::scan_and_link(&core, params).await?,
    "org_catalog.list_org_requests" = OrgCatalogListOrgRequests: NoDevice, any_program => super::org_catalog::requests::list_org_requests(&core, params).await?,
    "org_catalog.approve_request" = OrgCatalogApproveRequest: NoDevice, any_program, counted => super::org_catalog::requests::approve_request(&core, params).await?,
    "org_catalog.reject_request" = OrgCatalogRejectRequest: NoDevice, any_program, counted => super::org_catalog::requests::reject_request(&core, params).await?,
    "vaultRecoverySaved" = VaultRecoverySaved: NoDevice => super::vault::shown::recovery_saved(&core).await?,
    "vaultShowRecovery" = VaultShowRecovery: NoDevice => super::vault::shown::show_recovery(&core).await?,
    "vaultRecover" = VaultRecover: NoDevice => super::vault::shown::recover(&core, params).await?,
    "vaultKeep" = VaultKeep: NoDevice, counted => super::vault::shown::keep(&core, params).await?,
    "vaultKeepNew" = VaultKeepNew: NoDevice, counted => super::vault::shown::keep_new(&core, params).await?,
    "vaultList" = VaultList: NoDevice => super::agent_vault::list(&core, params.unwrap_or_default())?,
    "vaultGet" = VaultGet: NoDevice => super::agent_vault::get(&core, params).await?,
    "vaultUpsert" = VaultUpsert: NoDevice, counted => super::agent_vault::upsert(&core, params)?,
    "vaultDelete" = VaultDelete: NoDevice, counted => super::agent_vault::delete(&core, params)?,
    "vaultAuditLog" = VaultAuditLog: NoDevice => super::agent_vault::audit_log(&core, params.unwrap_or_default())?,
    "vaultRequests" = VaultRequests: NoDevice => super::agent_vault::requests(&core, params.unwrap_or_default()),
    "vaultRequestSubmit" = VaultRequestSubmit: NoDevice, counted => super::agent_vault::submit_request(&core, params).await?,
    "vaultRequestCancel" = VaultRequestCancel: NoDevice => super::agent_vault::cancel_request(&core, params).await?,
    "vaultApprovals" = VaultApprovals: Owner => super::agent_vault::approvals(&core, params.unwrap_or_default()),
    "vaultApprovalAnswer" = VaultApprovalAnswer: Owner, counted => super::agent_vault::answer_approval(&core, &client.peer, params).await?,
    "vaultResolveBrowser" = VaultResolveBrowser: NoDevice => super::agent_vault::resolve_for_browser(&core, params).await?,
    "vaultStageDocument" = VaultStageDocument: NoDevice => super::agent_vault::stage_document(&core, params).await?,
    "vaultLoginMatch" = VaultLoginMatch: Owner => super::agent_vault::login_match(&core, params)?,
    "vaultLoginUpdate" = VaultLoginUpdate: Owner => super::agent_vault::login_update(&core, params)?,
    "vaultNeverList" = VaultNeverList: Owner => super::agent_vault::never_list(&core)?,
    "vaultNeverSet" = VaultNeverSet: Owner => super::agent_vault::never_set(&core, params)?,
    "bugReportDiagnose" = BugReportDiagnose: Full, any_program => super::bug_reports::diagnose(&core, params.unwrap_or_default()),
    "bugReportsPending" = BugReportsPending: Full, any_program => super::bug_reports::list_pending(&core, params.unwrap_or_default()),
    "bugReportSubmit" = BugReportSubmit: NoDevice, counted => super::bug_reports::submit(&core, params).await?,
    "bugReportCancel" = BugReportCancel: Owner => super::bug_reports::cancel(&core, params).await?,
    "swarmSafety" = SwarmSafety: Watch, any_program => super::swarm_safety::view(&core),
    "freezeAll" = FreezeAll: Full => super::swarm_safety::freeze_all(&core, params.unwrap_or_default()).await,
    "unfreezeAll" = UnfreezeAll: Full => super::swarm_safety::unfreeze_all(&core, params.unwrap_or_default()).await?,
    "setSwarmSafetyConfig" = SetSwarmSafetyConfig: Owner => super::swarm_safety::set_config(&core, params)?,
    "forceQueuedSpawn" = ForceQueuedSpawn: Full => super::swarm_safety::force_queued_spawn(&core, params)?,
    "cancelQueuedSpawn" = CancelQueuedSpawn: Full => super::swarm_safety::cancel_queued_spawn(&core, params)?,
    "drafts" = Drafts: Watch => core.drafts().get(params.unwrap_or_default().keys.as_deref()),
    "setDraft" = SetDraft: Owner => super::drafts::set(&core, params)?,
    "diagramLayout" = DiagramLayout: Owner => super::diagrams::layout(&core, params),
    "setDiagramLayout" = SetDiagramLayout: Owner => super::diagrams::set_layout(&core, params)?,
    "setPreference" = SetPreference: Owner => super::preferences::set(&core, params)?,
    "setWorktreeDefault" = SetWorktreeDefault: Owner => super::preferences::set_worktree_default(&core, params)?,
    "browserProfileUpsert" = BrowserProfileUpsert: Owner, counted => super::browser_profiles::upsert(&core, params)?,
    "browserProfileDelete" = BrowserProfileDelete: Owner, counted => super::browser_profiles::delete(&core, params)?,
    "browserProfileSetGlobal" = BrowserProfileSetGlobal: Owner, counted => super::browser_profiles::set_global(&core, params)?,
    "browserProfileSetSpace" = BrowserProfileSetSpace: Owner, counted => super::browser_profiles::set_space(&core, params)?,
    "browserProfileSetProject" = BrowserProfileSetProject: Owner, counted => super::browser_profiles::set_project(&core, params)?,
    "browserProfileResolve" = BrowserProfileResolve: Watch, any_program => super::browser_profiles::resolve(&core, params)?,
    "theme" = Theme: Watch, any_program => super::themes::palette_for(&core, params.unwrap_or_default()),
    "typeWhenReady": Full => super::session::type_when_asked(&core, client, parse(params)?),
    "reconnectSsh" = ReconnectSsh: Full => super::session::reconnect(&core, params).await?,
    "stopReading" = StopReading: Full => super::session::stop_reading(&core, params)?,
    "terminalText" = TerminalText: Watch => super::session::terminal_text(&core, params).await?,
    "typeInTerminal" = TypeInTerminal: Full => super::requests::type_in_terminal(&core, client, params).await?,
    "newTerminal" = NewTerminal: Full => super::spare::new_terminal(&core, params).await?,
    "runCommand" = RunCommand: Full => super::spare::run_command(&core, params).await?,
    "stopCommand" = StopCommand: Full => super::session::stop_command(&core, params).await?,
    "terminalIdle" = TerminalIdle: Watch => super::session::terminal_idle(&core, params).await?,
    "showTerminals" = ShowTerminals: Full => super::spare::show_terminals(&core).await?,
    "stripShell" = StripShell: Full => super::spare::strip_shell(&core, params).await?,
    "openSshTerminal" = OpenSshTerminal: Full, counted => super::spare::open_ssh_terminal(&core, params).await?,
    "themes" = Themes: Watch, any_program => super::themes::listed(&core),
    "saveTheme" = SaveTheme: Owner => super::themes::save(&core, params.theme)?,
    "deleteTheme" = DeleteTheme: Owner => super::themes::delete(&core, &params.id)?,
    "themeFromPixels" = ThemeFromPixels: Watch, counted => super::wallpaper::theme_from_pixels(params)?,
    "codeHostPulls" = CodeHostPulls: Watch => super::codehost::pulls(&core, client.id, params).await,
    "codeHostTrackedContext" = CodeHostTrackedContext: Watch => {
        super::codehost::tracked_context(&core, params).await
    },
    "codeHostTracked" = CodeHostTracked: Watch => {
        super::codehost::tracked(&core, client.id, params).await
    },
    "outsideAccess" = OutsideAccess: NoDevice => core.outside().view(),
    "answerOutside" = AnswerOutside: NoDevice, signs("Let a program outside Sikemux drive your chats."), counted => super::outside::answer(&core, params)?,
    "changeOutside" = ChangeOutside: NoDevice, signs("Change what a program outside Sikemux may do with your chats."), counted => super::outside::change(&core, params)?,
    "hosts" = Hosts: Watch, any_program => super::hosts::rows_for_peer(&core, &client.peer),
    "hostStats" = HostStats: Watch => super::host_stats::read(&core, params),
    "hostDiagnosis" = HostDiagnosis: Watch => super::diagnosis::diagnose(&core, params),
    "appIcon" = AppIcon: Watch => super::host_stats::apps::icon(&core, params).await?,
    "checkSshHost" = CheckSshHost: NoDevice => super::hosts::install::check_ssh_host(&core, params)?,
    "installHost" = InstallHost: NoDevice => super::hosts::install::install_host(&core, params).await?,
    "hostSetup" = HostSetup: NoDevice => super::hosts::install::host_setup(&core, params).await?,
    "dismissHostSetup" = DismissHostSetup: NoDevice => super::hosts::install::dismiss_host_setup(&core, params)?,
    "linkHost": NoDevice, signs("Link another computer to this one."), counted => answer(super::hosts::link_host(&core, parse(params)?).await?),
    "openOnHost" = OpenOnHost: NoDevice, counted => super::hosts::open::open_on(&core, params).await?,
    "moveChatToHost" = MoveChatToHost: NoDevice, counted => super::hosts::chat_move::move_chat(&core, params).await?,
    "sendSession" = SendSession: NoDevice, counted => super::hosts::transfer::send_session(&core, params).await?,
    "requireApproval" = RequireApproval: Owner => remote::require_approval_for_peer(&core, &client.peer)?,
    "setRequireApproval" = SetRequireApproval: Owner => {
        signs_if(&core, client, !params.require_approval, "Let devices pair with this computer without asking you.").await?;
        remote::set_require_approval_for_peer(&core, &client.peer, params)?
    },
    "tailnetOnly": NoDevice => answer(remote::TailnetOnlySetting {
        tailnet_only: core.servers().personal_default().remote.tailnet_only(),
    }),
    "setTailnetOnly": NoDevice => {
        let params: remote::TailnetOnlySetting = parse(params)?;
        signs_if(&core, client, !params.tailnet_only, "Let devices reach this host outside your tailnet.").await?;
        answer(remote::set_tailnet_only(&core, params).await?)
    },
    "trustHeldRemote" = TrustHeldRemote: NoDevice, signs("Bring back the devices and computers this computer set aside.") => remote::trust_held(&core).await?,
    "forgetHeldRemote" = ForgetHeldRemote: NoDevice => remote::discard_held(&core)?,
    "questions" = Questions: Watch, any_program => questions::views(&core),
    // phone-compat: 0.2.0
    "answerQuestion" = AnswerQuestion: Full, counted => {
        questions::answer_from_client(&core, &client.peer, questions::AnswersParams { answers: vec![params] }).await?
    },
    "answerQuestions" = AnswerQuestions: Full, counted => questions::answer_from_client(&core, &client.peer, params).await?,
    "takeoverTabClosed" = TakeoverTabClosed: Owner => questions::takeover_tab_closed(&core, params.agent_id, params.tab_id).await,
    "handBrowserTab" = HandBrowserTab: Owner => questions::hand_browser_tab(&core, &client.peer, params).await?,
    "answerCall" = AnswerCall: Full, counted => person_calls::answer(&core, &client.peer, params).await?,
    "answerCallsBatch" = AnswerCallsBatch: Full, counted => super::approvals::answer_batch(&core, &client.peer, params).await?,
    "snoozeCall" = SnoozeCall: Full, counted => {
        let call_id = params.id.clone();
        person_calls::snooze(&core, &client.peer, params)?;
        super::ask_inbox::on_call_snoozed(&core, &call_id);
        core.settling().notify();
        core.harness().questions.wake.now();
    },
    "sendTargets" = SendTargets: Watch => super::peer_send::send_targets(&core, params),
    "teamPresence" = TeamPresence: Watch => super::team_presence::team_presence(&core, params),
    "teamOnline" = TeamOnline: Watch => super::team_presence::online(&core),
    "forwardAskToTeammate" = ForwardAskToTeammate: Full, counted => super::peer_send::forward_ask(&core, &client.peer, params).await?,
    "reclaimForwardedAsk" = ReclaimForwardedAsk: Full, counted => super::peer_send::reclaim_ask(&core, &client.peer, params).await?,
    "sendBackForwardedAsk" = SendBackForwardedAsk: Full, counted => super::peer_send::send_back_ask(&core, &client.peer, params).await?,
    "sendArtifactToTeammate" = SendArtifactToTeammate: Full, counted => super::peer_send::send_artifact(&core, &client.peer, params).await?,
    "sendHtmlToTeammate" = SendHtmlToTeammate: Full, counted => super::peer_send::send_html(&core, &client.peer, params).await?,
    "sendChatToTeammate" = SendChatToTeammate: Full, counted => super::peer_send::send_chat(&core, &client.peer, params).await?,
    "sendScreenshotToTeammate" = SendScreenshotToTeammate: Full, counted => super::peer_send::send_screenshot(&core, &client.peer, params).await?,
    "cancelTeammateSend" = CancelTeammateSend: Full => super::peer_send::cancel_send(&core, &client.peer, params).await?,
    "continueReceivedChat" = ContinueReceivedChat: Full, counted => super::peer_send::continue_received_chat(&core, params).await?,
    "attentionState" = AttentionState: Watch => super::attention_calls::state(&core).await?,
    "setAttentionPolicy" = SetAttentionPolicy: Owner, counted => super::attention_calls::set_policy(&core, params).await?,
    "flushDecisionDeck" = FlushDecisionDeck: Full, counted => super::attention_calls::flush_deck(&core, &client.peer, params).await?,
    "releaseOutboundBundle" = ReleaseOutboundBundle: Owner, counted => super::attention_calls::release_bundle(&core, params).await?,
    "graduatePlaybookRule" = GraduatePlaybookRule: Owner, counted => super::playbook::graduate(&core, client.peer.clone(), params).await?,
    "dismissGraduationCandidate" = DismissGraduationCandidate: Owner, counted => super::playbook::dismiss_graduation(&core, client.peer.clone(), params).await?,
    "liveActivity" = LiveActivity: Watch => super::notify::live_activity(&core, &client.peer, params)?,
    // phone-compat: 0.2.0
    "callSeen" = CallSeen: Watch => { let _ = params; },
    // phone-compat: 0.2.0
    "callNotMine" = CallNotMine: Full, counted => { let _ = params; },
    "placePin" = PlacePin: Full, counted => super::pins::place(&core, params).await?,
    "placePins" = PlacePins: Full, counted => super::pins::place_batch(&core, params).await?,
    "notePin" = NotePin: Full, counted => super::pins::note(&core, params).await?,
    "pinLooksRight" = PinLooksRight: Full, counted => super::pins::looks_right(&core, params).await?,
    "pinAfter" = PinAfter: Full => super::pins::after(&core, params).await?,
    "pinPicture" = PinPicture: Watch => super::pins::picture(&core, params).await?,
    "checkDesktopAction" = CheckDesktopAction: Owner => super::desktop_holds::check(&core, params).await?,
    "agentMessages": Watch, any_program => answer(messages::agent_messages(&core, parse(params)?).await?),
    "boards" = Boards: Watch, any_program => board::boards(&core),
    "board" = Board: Watch, any_program => board::board(&core, params).await?,
    "projectTasks" = ProjectTasks: Watch => super::task_list::read(&core, params).await?,
    "workFeed" = WorkFeed: Watch => super::work::feed(&core, params).await?,
    "workDetail" = WorkDetail: Watch => super::work::detail(&core, params).await?,
    "workStream": Watch => answer(super::work::read(&core, parse(params)?).await?),
    "workCheckExternal" = WorkCheckExternal: Full => super::work::check_external(&core, params).await?,
    "workRuns" = WorkRuns: Watch => super::work::runs(&core, params).await?,
    "workSetPaused" = WorkSetPaused: Full, counted => super::work::set_paused(&core, params).await?,
    "workRunNow" = WorkRunNow: Full, counted => super::work::run_now(&core, params).await?,
    "workPromoteRun" = WorkPromoteRun: Full, counted => super::work::promote_run(&core, params).await?,
    "workSetLifecycle" = WorkSetLifecycle: Full, counted => super::work::set_lifecycle(&core, params).await?,
    "teammateAsking" = TeammateAsking: Full, counted => super::teammate_asks::set_asking(&core, params).await?,
    "setTeammateAskTrust" = SetTeammateAskTrust: Full, counted => super::teammate_asks::set_trust(&core, params).await?,
    "a2aThreads" = A2AThreads: Watch, any_program => super::peer_a2a::list_threads(&core, params),
    "a2aThreadControl" = A2AThreadControl: Full, counted => super::peer_a2a::control_thread(&core, params)?,
    "a2aThreadFeed" = A2AThreadFeed: Watch, any_program => super::peer_a2a::thread_feed(&core, params)?,
    "a2aThreadReply" = A2AThreadReply: Full, counted => super::peer_a2a::thread_reply(&core, params).await?,
    "a2aThreadStop" = A2AThreadStop: Full, counted => super::peer_a2a::thread_stop(&core, params)?,
    "a2aTrustList" = A2ATrustList: Watch, any_program => super::teammate_asks::list_a2a_trust(&core, params).await?,
    "setTeammateA2ATrust" = SetTeammateA2ATrust: Full, counted => super::teammate_asks::set_a2a_trust_rpc(&core, params).await?,
    "boardUpdate" = BoardUpdate: Full, counted => board::person_update(&core, params).await?,
    "takeStep" = TakeStep: Full, counted_by("step") => super::turn_state::take_step(&core, params).await?,
    "turnPicture" = TurnPicture: Watch => super::pictures::picture(&core, params).await?,
    "setLandedMeans" = SetLandedMeans: Full, counted => super::landing::set_landed_means(&core, params).await?,
    "boardSettings" = BoardSettings: Full => {
        signs_if(&core, client, board::raises_spend_ceiling(&core, &params), "Let agents spend more on this project before you hear of it.").await?;
        board::person_settings(&core, params).await?
    },
    "setDesks" = SetDesks: Owner => goals::set_desks(&core, client.id, params),
    "overruleDecision" = OverruleDecision: Full, counted => {
        board::goal::overrule(&core, params).await?
    },
    "undoOverrule" = UndoOverrule: Full, counted => {
        board::goal::undo_overrule(&core, params).await?
    },
    "shareProject" = ShareProject: Full => super::shares::share(&core, params).await?,
    "unshareProject" = UnshareProject: Full => super::shares::unshare(&core, params).await?,
    "setProjectSharePaused" = SetProjectSharePaused: Full => {
        super::shares::set_paused(&core, params).await?
    },
    "dismissShareSuggestion" = DismissShareSuggestion: Full => {
        super::shares::dismiss_suggestion(&core, params).await
    },
    "requestOrgRepoApproval" = RequestOrgRepoApproval: Full => {
        super::shares::request_repo_approval(&core, params).await?
    },
    "projectSharing" = ProjectSharing: Watch => super::shares::sharing(&core, &params.project).await,
    "teamSharing" = TeamSharing: Watch => super::shares::team_sharing(&core).await,
    "triage" = Triage: Full => {
        super::triage::triage(&core, params).await?
    },
    "playbook" = Playbook: Watch => super::playbook::read(&core, client.peer.clone(), params).await?,
    "spaceContext" = SpaceContext: Watch, any_program => super::project_cards::read_space_context(&core, params).await?,
    "setProjectCard" = SetProjectCard: Full => super::project_cards::set_project_card(&core, params).await?,
    "memory" = Memory: Watch, any_program => memory::person_view(&core, client.peer.clone(), params).await?,
    "memoryAdd" = MemoryAdd: Full => memory::person_add(&core, client.peer.clone(), params).await?,
    "memoryUpdate" = MemoryUpdate: Full => memory::person_update(&core, client.peer.clone(), params).await?,
    "promoteRules" = PromoteRules: Owner => memory::promote_all(&core, client.peer.clone(), params).await?,
    "memoryCheckStale" = MemoryCheckStale: Owner => memory::check_stale(&core, client.peer.clone(), params).await?,
    "memoryDreamNow": Owner => {
        let mut req: memory::dream::DreamRequest = parse(params)?;
        req.manual = true;
        let backend = memory::dream::ProviderDreamBackend::new(core.clone(), reqwest::Client::new());
        let remine_hook = memory::SourceReMineHook::new(core.clone());
        let hooks: [&dyn memory::dream::DreamReMineHook; 1] = [&remine_hook];
        answer(
            memory::dream::run_dream_pass(
                &core,
                req,
                &backend,
                &hooks,
                sikemux_process::clock::epoch_ms(),
            )
            .await?,
        )
    },
    "sourceList": Watch => {
        let req: SourceListParams = parse(params)?;
        answer(memory::list_sources(
            &core,
            &req.store_key,
            req.org_id.as_deref(),
            req.kind.as_deref(),
            req.include_archived,
            req.limit.unwrap_or(50),
        )?)
    },
    "sourceGet": Watch => {
        let req: SourceGetParams = parse(params)?;
        if req.anchor.is_some() || req.char_offset.is_some() {
            answer(memory::read_source_window(
                &core,
                &req.source_id,
                req.org_id.as_deref(),
                req.anchor.as_deref(),
                req.char_offset,
                req.window_chars.unwrap_or(3_600),
                req.agent_id.as_deref(),
            )?)
        } else {
            answer(memory::get_source(
                &core,
                &req.source_id,
                req.org_id.as_deref(),
                req.agent_id.as_deref(),
            )?)
        }
    },
    "sourceIngest": Full => {
        let req: memory::IngestSourceRequest = parse(params)?;
        answer(memory::ingest_source(&core, req)?)
    },
    "sourceDelete": Full => {
        let req: SourceDeleteParams = parse(params)?;
        let deleted = memory::delete_source(
            &core,
            &req.source_id,
            req.org_id.as_deref(),
        )?;
        answer(json!({ "ok": true, "deleted": deleted, "sourceId": req.source_id }))
    },
    "memoryDreamRollback": Owner => {
        let req: DreamRollbackParams = parse(params)?;
        memory::dream::rollback_dream_run(
            &core,
            &req.store_key,
            req.org_id.as_deref(),
            &req.dream_run_id,
            sikemux_process::clock::epoch_ms(),
        )?;
        answer(json!({ "ok": true, "dreamRunId": req.dream_run_id }))
    },
    "memoryCandidateDismiss": Full => {
        let req: CandidateDismissParams = parse(params)?;
        let dismissed = memory::dream::dismiss_candidate(
            &core,
            &req.store_key,
            req.org_id.as_deref(),
            &req.candidate_id,
            sikemux_process::clock::epoch_ms(),
        )?;
        answer(dismissed)
    },
    "memoryCandidateObserve": Full => {
        let req: CandidateObserveParams = parse(params)?;
        let now_ms = sikemux_process::clock::epoch_ms();
        let taint = req.read_untrusted.then(|| super::space::taint::TaintState {
            read_untrusted: true,
            untrusted_sources: vec!["rpc_candidate_observe".to_owned()],
            updated_at: now_ms,
            ..super::space::taint::TaintState::default()
        });
        let input = memory::dream::disambiguate::CandidateSignalInput {
            store_key: req.store_key,
            org_id: req.org_id,
            proposed_text: req.proposed_text,
            proposed_kind: req.proposed_kind,
            about: req.about,
            session_id: req.session_id,
            work_id: req.work_id,
            author_id: req.author_id,
            source_refs: req.source_refs,
            taint,
            sensitive: req.sensitive,
            person_authored: req.person_authored,
            now_ms,
        };
        answer(memory::dream::record_candidate_observation(&core, input)?)
    },
    "memoryDreamEdges": Watch => {
        let req: DreamEdgesParams = parse(params)?;
        answer(memory::dream::list_edges(
            &core,
            &req.store_key,
            req.org_id.as_deref(),
        )?)
    },
    "auditorRun": Owner => {
        let trace: super::auditor::stage0::CompletedRunTrace = parse(params)?;
        let backend = super::auditor::ProviderAuditBackend::new(core.clone(), reqwest::Client::new());
        answer(
            super::auditor::audit_completed_run(
                &core,
                &trace,
                &backend,
                None,
                sikemux_process::clock::epoch_ms(),
            )
            .await?,
        )
    },
    "auditorRuns": Watch => {
        let req: AuditorRunsParams = parse(params)?;
        answer(super::auditor::list_audit_runs(
            &core,
            &req.project_key,
            req.org_id.as_deref(),
            req.limit.unwrap_or(50),
        )?)
    },
    "auditorEvaluate": Full => {
        let call: super::auditor::detector::LiveToolCall = parse(params)?;
        answer(super::auditor::evaluate_live_detectors(&core, &call)?)
    },
    "detectorList": Watch => {
        let req: DetectorListParams = parse(params)?;
        answer(super::auditor::list_detectors(
            &core,
            &req.scope_key,
            req.org_id.as_deref(),
            req.include_retired,
        )?)
    },
    "detectorFeedback": Full => {
        let req: DetectorFeedbackParams = parse(params)?;
        let (rule, transition) = super::auditor::record_detector_feedback(
            &core,
            &req.scope_key,
            req.org_id.as_deref(),
            &req.detector_id,
            req.confirmed,
            sikemux_process::clock::epoch_ms(),
        )?;
        answer(json!({ "rule": rule, "transition": transition }))
    },
    "detectorSetLifecycle": Owner => {
        let req: DetectorSetLifecycleParams = parse(params)?;
        let (rule, transition) = super::auditor::set_detector_lifecycle(
            &core,
            &req.scope_key,
            req.org_id.as_deref(),
            &req.detector_id,
            req.lifecycle,
            true,
            sikemux_process::clock::epoch_ms(),
        )?;
        answer(json!({ "rule": rule, "transition": transition }))
    },
    "edits": Watch, any_program => answer(edits::read_edits(&core, parse(params)?).await?),
    "changeOwners" = ChangeOwners: Watch, any_program => edits::change_owners(&core, params).await?,
    "commitLines" = CommitLines: Watch, any_program => who_wrote::lines(&core, params).await?,
    "inbox": Watch, any_program => answer(inbox::read(&core).await?),
    "digest" = Digest: Watch, any_program => inbox::read_digest(&core, params).await?,
    "ports" = Ports: Owner => super::ports::project_ports(&core, client.id, params.project).await?,
    "testResults": Owner => answer(super::tasks::module_tests(&core, parse::<super::tasks::ProjectParams>(params)?.project).await?),
    "projectConfig" = ProjectConfig: Owner => super::tasks::project_config(params.project).await?,
    "startPreview" = StartPreview: Owner, counted => super::tasks::start_preview(&core, params.project).await?,
    "tasks" = Tasks: Owner => super::tasks::list(&core, params.project).await?,
    "taskRuns" = TaskRuns: Owner => super::tasks::runs(&core),
    "setupState" = SetupState: Watch => super::setup_check::state(&core, params).await?,
    "setupCheck" = SetupCheck: Owner, counted => super::setup_check::check(&core, &params.project).await?,
    "taskStart" = TaskStart: Owner, counted => super::tasks::start(&core, params).await?,
    "taskRerunFailed" = TaskRerunFailed: Owner, counted => super::tasks::rerun_failed(&core, params).await?,
    "taskStop" = TaskStop: Owner => super::harness::stop_runs(&core, params).await,
    "trustAsks" = TrustAsks: Owner => super::tasks::asks(&core),
    "answerTrust" = AnswerTrust: Owner => super::tasks::answer_trust_for(&core, &client.peer, params)?,
    "addTask" = AddTask: Owner => super::tasks::add(&core, params).await?,
    "removeTask" = RemoveTask: Owner => super::tasks::remove(&core, params).await?,
    "setCheck" = SetCheck: Owner => super::tasks::set_check(&core, params).await?,
    "smartPick" = SmartPick: Watch => super::launching::smart_pick(&core, params).await?,
    "agentModels": NoDevice => answer(super::chat::models_of(&core, &parse::<super::chat::AgentModelsParams>(params)?.agent)),
    "plugin" = Plugin: Owner, counted_by("plugin") => plugins::window_call(&core, params).await,
    "releaseNotes" = ReleaseNotes: Watch => super::about::release_notes(&core, params).await?,
    "releaseAvatars" = ReleaseAvatars: Watch => super::about::release_avatars(params).await,
    "hostTools" = HostTools: Watch => super::about::tools().await?,
    "whatsNew" = WhatsNew: Watch => super::about::whats_new(&core),
    "cliInstall" = CliInstall: Watch => super::cli_install::status().await?,
    "installCli" = InstallCli: Owner, counted => super::cli_install::install().await?,
    "renameAccountDevice" = RenameAccountDevice: NoDevice => super::account::devices::rename_device(&core, params).await?,
    "removeAccountDevice" = RemoveAccountDevice: NoDevice => super::account::devices::remove_device(&core, params).await?,
    "accountPhones" = AccountPhones: NoDevice => super::account::devices::phones(&core).await?,
    "servers.list" = ServersList: Watch => super::servers_calls::list(&core),
    "servers.discover" = ServersDiscover: NoDevice => super::servers_calls::discover(&core, params).await?,
    "servers.add" = ServersAdd: NoDevice => super::servers_calls::add(&core, params).await?,
    "servers.sign_in" = ServersSignIn: NoDevice, signs("Sign this computer in to a Sikemux server.") => {
        super::servers_calls::sign_in(&core, params, client.peer.clone()).await?
    },
    "servers.sign_in_finish" = ServersSignInFinish: NoDevice, until(signed) => {
        super::servers_calls::sign_in_finish(&core, params).await?
    },
    "servers.sign_in_cancel" = ServersSignInCancel: NoDevice => {
        super::servers_calls::sign_in_cancel(&core, params)?
    },
    "servers.sign_out" = ServersSignOut: NoDevice => {
        super::servers_calls::sign_out(&core, params, &client.peer).await?
    },
    "servers.remove" = ServersRemove: NoDevice => {
        super::servers_calls::remove(&core, params, &client.peer).await?
    },
    "showFiles" = ShowFiles: Watch => super::open_files::show(&core, client.id, params)?,
    "plugins" = Plugins: Watch => plugins::listed(&core).await,
    "pluginSetDisabled" = PluginSetDisabled: Owner => plugins::set_disabled(&core, params),
    "pluginStream" = PluginStream: Owner => plugins::stream(&core, super::connection::connection_of(&core, client)?, params)?,
    "pluginSignIn": Owner, any_program => {
        plugins::not_an_agent(client).await?;
        answer(plugins::sign_in(&core, super::connection::connection_of(&core, client)?, parse(params)?)?)
    },
    "signInCallback": Owner, any_program => {
        plugins::not_an_agent(client).await?;
        answer(plugins::sign_in_callback(&core, parse(params)?)?)
    },
    "files.list" = FilesList: Full => edits::on_disk(move || crate::files::list(params)).await?,
    "files.kinds" = FilesKinds: Full => edits::on_disk(move || crate::files::kinds(params)).await?,
    "files.read" = FilesRead: Full => edits::on_disk(move || crate::files::read(params, crate::files::PIECE_BYTES)).await?,
    "files.create" = FilesCreate: Full => edits::on_disk(move || crate::files::create(params)).await?,
    "files.rename" = FilesRename: Full => edits::on_disk(move || crate::files::rename(params)).await?,
    "files.delete" = FilesDelete: Full => edits::on_disk(move || crate::files::delete(params)).await?,
    "files.copyInto" = FilesCopyInto: Full => edits::on_disk(move || crate::files::copy_into(params)).await?,
    "files.writeBytes" = FilesWriteBytes: Full => edits::on_disk(move || crate::files::write_bytes(params)).await?,
    "files.preview" = FilesPreview: Full => edits::on_disk(move || crate::files::preview(params)).await?,
    "files.bytes" = FilesBytes: Full => edits::on_disk(move || crate::files::bytes(params)).await?,
    "files.write" = FilesWrite: Full => edits::write_file(&core, params).await?,
    "lsp.claim" = LspClaim: Full => lsp::claim(client.id, params),
    "lsp.languages" = LspLanguages: Full => lsp::languages().await?,
    "lsp.install" = LspInstall: Full => lsp::install(params).await?,
    "lsp.start" = LspStart: Full => lsp::start(&core, params).await?,
    "lsp.stop" = LspStop: Full => lsp::stop(params).await?,
    "lsp.open" = LspOpen: Full => lsp::open(client.id, params).await?,
    "lsp.change" = LspChange: Full => lsp::change(params).await?,
    "lsp.save" = LspSave: Full => lsp::save(params).await?,
    "lsp.close" = LspClose: Full => lsp::close(client.id, params).await?,
    "lsp.locations" = LspLocations: Full => lsp::locations(params).await?,
    "lsp.symbols" = LspSymbols: Full => lsp::symbols(params).await?,
    "lsp.diagnostics" = LspDiagnostics: Full => lsp::diagnostics_of(params),
    "git.pullRequestUrl" = GitPullRequestUrl: Watch, any_program => super::git::pull_request_url(&core, &client.peer, params).await?,
    "browserStreamStart" = BrowserStreamStart: Owner => super::browser_stream::start(&core, params).await?,
    "browserStreamNext" = BrowserStreamNext: Owner => super::browser_stream::next(&core, params).await?,
    "browserStreamInput" = BrowserStreamInput: Owner => super::browser_stream::input(&core, params).await?,
    "browserStreamStop" = BrowserStreamStop: Owner => super::browser_stream::stop(&core, params).await?,
    "browserTabs" = BrowserTabs: Owner => super::browser_stream::tabs(&core, params).await?,
    "browserNewTab" = BrowserNewTab: Owner => super::browser_stream::new_tab(&core, params).await?,
    "browserCloseTab" = BrowserCloseTab: Owner => super::browser_stream::close_tab(&core, params).await?,
    "voiceDictationStart" = VoiceDictationStart: Full => super::voice::dictation_start(&core, params)?,
    "voiceDictationAudio" = VoiceDictationAudio: Full => super::voice::dictation_audio(&core, params)?,
    "voiceDictationStop" = VoiceDictationStop: Full => super::voice::dictation_stop(&core, params).await?,
    "voiceDuetStart" = VoiceDuetStart: Full => super::voice::duet_start(&core, params)?,
    "voiceDuetUpdate" = VoiceDuetUpdate: Full => super::voice::duet_update(&core, params)?,
    "voiceDuetStop" = VoiceDuetStop: Full => super::voice::duet_stop(&core, params)?,
    "voiceConfigGet" = VoiceConfigGet: Watch, any_program => super::voice::config_get(&core),
    "voiceConfigSet" = VoiceConfigSet: Owner => super::voice::config_set(&core, params)?,
    "thoughtDump" = ThoughtDump: Full, counted => {
        super::intake::thought_dump(&core, &client.peer, params).await?
    },
    "thoughtReceiptAction" = ThoughtReceiptAction: Full, counted => {
        super::intake::thought_receipt_action(&core, &client.peer, params).await?
    },
    "thoughtList" = ThoughtList: Watch, any_program => {
        super::intake::thought_list(&core, params.unwrap_or_default())
    },
    "actionMandatesList": Owner => {
        let p: ActionMandatesListParams =
            parse(if params.is_null() { json!({}) } else { params })?;
        let (org_rules, project_rules) = core
            .action_mandates()
            .list_rules(p.org_id.as_deref(), p.project.as_deref());
        answer(json!({
            "orgRules": org_rules,
            "projectRules": project_rules,
        }))
    },
    "actionMandatesSet": Owner, signs("Change ActionMandate policy rules.") => {
        let p: ActionMandatesSetParams = parse(params)?;
        let updated = if let Some(rule_id) = p.remove_rule_id.as_deref() {
            core.action_mandates()
                .remove_rule(p.scope, &p.scope_id, rule_id)
                .map_err(CoreError::from)?
        } else if let Some(rule) = p.upsert {
            core.action_mandates()
                .upsert_rule(p.scope, &p.scope_id, rule)
                .map_err(CoreError::from)?
        } else if let Some(rules) = p.rules {
            core.action_mandates()
                .set_rules(p.scope, &p.scope_id, rules)
                .map_err(CoreError::from)?
        } else {
            return Err(CoreError::from(
                "actionMandatesSet requires `rules`, `upsert`, or `removeRuleId`",
            ));
        };
        answer(json!({
            "scope": p.scope,
            "scopeId": p.scope_id,
            "rules": updated,
        }))
    },
    "actionMandateTest": Owner => {
        let p: ActionMandateTestParams = parse(params)?;
        let eval = core
            .action_mandates()
            .evaluate(&p.context, p.invariants.unwrap_or_default());
        answer(eval)
    },
    "actionMandateLedger": Owner => {
        let p: super::action_mandate::ledger::LedgerQuery =
            parse(if params.is_null() { json!({}) } else { params })?;
        let report = core.action_mandates().ledger().query(&p);
        answer(report)
    },
    "summaryEgressPolicyList": Owner => {
        let policies = core.space().summary_egress().list();
        answer(json!({ "policies": policies }))
    },
    "summaryEgressPolicySet": Owner, signs("Change SummaryOnlyEgressGate scope policies.") => {
        let p: super::space::summary_egress::ScopeEgressPolicy = parse(params)?;
        let saved = core
            .space()
            .summary_egress()
            .set(p)
            .map_err(CoreError::from)?;
        if saved.summary_only {
            let core_for_mirror = core.clone();
            let _ = blocking(move || -> CoreResult<()> {
                super::memory::mirror::sync_all_scopes_for_core(&core_for_mirror);
                Ok(())
            })
            .await;
        }
        answer(saved)
    },
    "summaryEgressCheck": Owner => {
        const MAX_CHECK_TEXT_BYTES: usize = 256 * 1024;
        const MAX_CHECK_EXCERPTS: usize = 16;
        const MAX_CHECK_EXCERPT_BYTES: usize = 256 * 1024;
        const MAX_CHECK_SOURCE_REFS: usize = 32;

        let p: SummaryEgressCheckParams = parse(params)?;
        if p.text.len() > MAX_CHECK_TEXT_BYTES {
            return Err(CoreError::from(format!(
                "summaryEgressCheck text exceeds max size ({MAX_CHECK_TEXT_BYTES} bytes)"
            )));
        }
        if p.raw_source_excerpts.len() > MAX_CHECK_EXCERPTS {
            return Err(CoreError::from(format!(
                "summaryEgressCheck rawSourceExcerpts exceeds max count ({MAX_CHECK_EXCERPTS})"
            )));
        }
        let excerpt_bytes: usize = p.raw_source_excerpts.iter().map(String::len).sum();
        if excerpt_bytes > MAX_CHECK_EXCERPT_BYTES {
            return Err(CoreError::from(format!(
                "summaryEgressCheck rawSourceExcerpts exceeds max size ({MAX_CHECK_EXCERPT_BYTES} bytes)"
            )));
        }
        if p.source_refs.len() > MAX_CHECK_SOURCE_REFS {
            return Err(CoreError::from(format!(
                "summaryEgressCheck sourceRefs exceeds max count ({MAX_CHECK_SOURCE_REFS})"
            )));
        }
        let policy = p
            .policy
            .or_else(|| {
                p.scope_key
                    .as_deref()
                    .and_then(|k| core.space().summary_egress().get(k))
            })
            .unwrap_or_else(|| {
                super::space::summary_egress::ScopeEgressPolicy::summary_only_default(
                    p.scope_key.unwrap_or_else(|| "check".to_owned()),
                )
            });
        let report = blocking(move || -> CoreResult<_> {
            let raw_refs: Vec<&str> = p.raw_source_excerpts.iter().map(String::as_str).collect();
            let project_root = p.project_root.as_deref().map(std::path::Path::new);
            Ok(super::space::summary_egress::enforce(
                &super::space::summary_egress::SummaryEgressRequest {
                    text: &p.text,
                    mode: p.mode,
                    policy,
                    source_refs: p.source_refs,
                    raw_source_excerpts: raw_refs,
                    project_root,
                },
            ))
        })
        .await?;
        answer(report)
    },
    "mcpExportTokenMint": Owner, signs("Mint a scoped read-only MCP export token.") => {
        let p: super::mcp_export::MintExportTokenRequest = parse(params)?;
        let minted = core
            .mcp_export()
            .mint_token(p)
            .map_err(CoreError::from)?;
        answer(minted)
    },
    "mcpExportTokenList": Owner => {
        let tokens = core.mcp_export().list_tokens();
        answer(json!({ "tokens": tokens }))
    },
    "mcpExportTokenRevoke": Owner, signs("Revoke an MCP export token.") => {
        let p: McpExportTokenRevokeParams = parse(params)?;
        let revoked = core
            .mcp_export()
            .revoke_token(&p.id)
            .map_err(CoreError::from)?;
        answer(revoked)
    },
    "saasIngestStatus": Watch, any_program => {
        answer(core.saas_ingest().status(&core))
    },
    "saasIngestConfigSet": Owner, signs("Configure passive SaaS research ingestion.") => {
        let p: super::saas_ingest::types::SaasIngestConfig = parse(params)?;
        let saved = core
            .saas_ingest()
            .set_config(p)
            .map_err(CoreError::from)?;
        answer(saved)
    },
    "saasIngestSync": Owner => {
        let p: SaasIngestSyncParams =
            parse(if params.is_null() { json!({}) } else { params })?;
        let connector = match p.connector.as_deref() {
            Some(raw) if !raw.trim().is_empty() => Some(
                super::saas_ingest::types::SaasConnectorKind::parse(raw).ok_or_else(|| {
                    CoreError::from(format!("unknown SaaS connector `{raw}`"))
                })?,
            ),
            _ => None,
        };
        let reports = core
            .saas_ingest()
            .sync_all(&core, connector, p.account_id.as_deref(), p.force)
            .await;
        answer(json!({ "reports": reports }))
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpExportTokenRevokeParams {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaasIngestSyncParams {
    #[serde(default)]
    connector: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionMandatesListParams {
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionMandatesSetParams {
    scope: super::action_mandate::MandatePolicyScope,
    scope_id: String,
    #[serde(default)]
    rules: Option<Vec<super::action_mandate::ActionMandateRule>>,
    #[serde(default)]
    upsert: Option<super::action_mandate::ActionMandateRule>,
    #[serde(default)]
    remove_rule_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionMandateTestParams {
    context: super::action_mandate::MandateActionContext,
    #[serde(default)]
    invariants: Option<super::action_mandate::SecurityInvariants>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryEgressCheckParams {
    text: String,
    #[serde(default = "default_summary_egress_check_mode")]
    mode: super::space::summary_egress::SummaryEgressMode,
    #[serde(default)]
    scope_key: Option<String>,
    #[serde(default)]
    policy: Option<super::space::summary_egress::ScopeEgressPolicy>,
    #[serde(default)]
    source_refs: Vec<String>,
    #[serde(default)]
    raw_source_excerpts: Vec<String>,
    #[serde(default)]
    project_root: Option<String>,
}

fn default_summary_egress_check_mode() -> super::space::summary_egress::SummaryEgressMode {
    super::space::summary_egress::SummaryEgressMode::StrictBlock
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DreamRollbackParams {
    store_key: String,
    #[serde(default)]
    org_id: Option<String>,
    dream_run_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidateDismissParams {
    store_key: String,
    #[serde(default)]
    org_id: Option<String>,
    candidate_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidateObserveParams {
    store_key: String,
    #[serde(default)]
    org_id: Option<String>,
    proposed_text: String,
    proposed_kind: memory::dream::store::ProposedKind,
    #[serde(default)]
    about: Vec<String>,
    session_id: String,
    #[serde(default)]
    work_id: Option<String>,
    #[serde(default)]
    author_id: Option<String>,
    #[serde(default)]
    source_refs: Vec<String>,
    #[serde(default)]
    read_untrusted: bool,
    #[serde(default)]
    sensitive: bool,
    #[serde(default)]
    person_authored: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DreamEdgesParams {
    store_key: String,
    #[serde(default)]
    org_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuditorRunsParams {
    project_key: String,
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectorListParams {
    scope_key: String,
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    include_retired: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectorFeedbackParams {
    scope_key: String,
    #[serde(default)]
    org_id: Option<String>,
    detector_id: String,
    confirmed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectorSetLifecycleParams {
    scope_key: String,
    #[serde(default)]
    org_id: Option<String>,
    detector_id: String,
    lifecycle: super::auditor::store::DetectorLifecycle,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceListParams {
    store_key: String,
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    include_archived: bool,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceGetParams {
    source_id: String,
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    anchor: Option<String>,
    #[serde(default)]
    char_offset: Option<usize>,
    #[serde(default)]
    window_chars: Option<usize>,
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceDeleteParams {
    source_id: String,
    #[serde(default)]
    org_id: Option<String>,
}

pub(super) fn parse<T: for<'de> Deserialize<'de>>(params: Value) -> CoreResult<T> {
    serde_json::from_value(params)
        .map_err(|error| CoreError::from(format!("the call's params do not fit: {error}")))
}

/// What a row does to its agent, as the calls above run it, for the host an agent's lead runs
/// on: [`ROW_ACTIONS`] names the same methods.
pub(crate) async fn row_action(core: &Arc<Core>, method: &str, params: Value) -> CoreResult<Value> {
    match method {
        "sleepAgent" => {
            let params: AgentParams = parse(params)?;
            answer(super::lifecycle::sleep_agent(core, &params.agent_id)?)
        }
        "renameAgent" => answer(names::rename_agent(core, parse(params)?).await?),
        "updateAgent" => answer(workspace::update_agent(core, parse(params)?)?),
        "closeAgents" => answer(workspace::close_agents(core, parse(params)?)?),
        "snoozeAgents" => answer(super::settling::snooze(core, parse(params)?)?),
        "reopenAgent" => {
            let params: AgentParams = parse(params)?;
            let taken = super::launching::person_reopens(core, params.agent_id).await?;
            super::launching::wake_chat(core, taken.agent_id.clone()).await?;
            answer(taken)
        }
        "settleAgents" => answer(super::settling::settle(core, parse(params)?)?),
        method => Err(format!("{method} is not something a row does to its agent").into()),
    }
}

/// The calls a row makes about its agent, which the host the agent runs on answers.
pub(crate) const ROW_ACTIONS: [&str; 7] = [
    "sleepAgent",
    "reopenAgent",
    "renameAgent",
    "updateAgent",
    "closeAgents",
    "snoozeAgents",
    "settleAgents",
];

/// A write to a project's board kept on another host goes to that host, signed here first.
async fn record_elsewhere(
    core: &Arc<Core>,
    client: &ClientConn,
    method: &str,
    params: &Value,
) -> Option<CoreResult<Value>> {
    if method == "boardSettings" {
        let settings = match parse(params.clone()) {
            Ok(settings) => settings,
            Err(error) => return Some(Err(error)),
        };
        let raising = board::raises_spend_ceiling(core, &settings);
        let why = "Let agents spend more on this project before you hear of it.";
        if let Err(error) = signs_if(core, client, raising, why).await {
            return Some(Err(error));
        }
    }
    let answered = super::hosts::record::app_write(core, &client.peer, method, params).await?;
    Some(answered.map_err(CoreError::from))
}

/// A write from the app to a project's board that a linked host sent this host, which keeps it:
/// [`super::hosts::record::APP_WRITES`] names the same methods.
pub(crate) async fn record_write(
    core: &Arc<Core>,
    method: &str,
    params: Value,
) -> CoreResult<Value> {
    match method {
        "boardUpdate" => answer(board::person_update(core, parse(params)?).await?),
        "boardSettings" => answer(board::person_settings(core, parse(params)?).await?),
        "overruleDecision" => answer(board::goal::overrule(core, parse(params)?).await?),
        "undoOverrule" => answer(board::goal::undo_overrule(core, parse(params)?).await?),
        "shareProject" => answer(super::shares::share(core, parse(params)?).await?),
        "unshareProject" => answer(super::shares::unshare(core, parse(params)?).await?),
        "boardHeldCard" => answer(board::hand_off::person_held_card(core, parse(params)?).await?),
        "memoryTake" => {
            let core = core.clone();
            blocking(move || {
                let folder = (params.get("project").and_then(Value::as_str)).unwrap_or_default();
                let id = (params.get("id").and_then(Value::as_u64))
                    .ok_or("a move names what it moves")?;
                let id = match params.get("kept").and_then(Value::as_bool) {
                    Some(true) => memory::line_entry(
                        &core,
                        folder,
                        id,
                        params.get("words").and_then(Value::as_str),
                    )?,
                    _ => id,
                };
                let taken = memory::moving::take_out(
                    &core,
                    folder,
                    id,
                    sikemux_view::memory::Store::Project,
                )?;
                Ok(serde_json::json!({
                    "record": memory::record_at(&core, folder),
                    "was": taken.was,
                    "entry": taken.going,
                }))
            })
            .await
        }
        "memoryPut" => {
            let core = core.clone();
            blocking(move || {
                let folder = (params.get("project").and_then(Value::as_str)).unwrap_or_default();
                let entry =
                    serde_json::from_value(params.get("entry").cloned().unwrap_or_default())
                        .map_err(|error| error.to_string())?;
                memory::moving::put_in(&core, folder, entry, sikemux_view::memory::Store::Project)?;
                Ok(memory::record_at(&core, folder)
                    .ok_or("the project keeps no rules or knowledge here")?)
            })
            .await
        }
        method if memory::APP_RECORD_WRITES.contains(&method) => {
            let folder = (params.get("project").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned();
            match method {
                "memoryAdd" => drop(memory::person_add(core, Peer::App, parse(params)?).await?),
                "memoryUpdate" => {
                    drop(memory::person_update(core, Peer::App, parse(params)?).await?)
                }
                _ => drop(memory::promote_all(core, Peer::App, parse(params)?).await?),
            }
            Ok(memory::record_at(core, &folder).unwrap_or_default())
        }
        board::own_writes::METHOD => {
            let at_home = board::own_writes::read(params)?;
            let core = core.clone();
            blocking(move || Ok(board::own_writes::write_here(&core, at_home)?)).await?;
            Ok(Value::Null)
        }
        method => Err(format!("{method} does not write a project's record").into()),
    }
}

/// Signs for `peer` on the server that owns it (fail-closed if a remote device's server is missing).
pub(crate) async fn sign_peer(core: &Core, peer: &Peer, what: &str) -> CoreResult<()> {
    match peer {
        Peer::Device { server_id, .. } => {
            let Some(server) = core.servers().for_peer(server_id) else {
                return Err(super::access::UNPAIRED.into());
            };
            server.remote.sign(peer, what).await
        }
        _ => {
            core.servers()
                .personal_default()
                .remote
                .sign(peer, what)
                .await
        }
    }
}

/// A call that signs for the person only with some values, such as letting a device in.
async fn signs_if(core: &Core, client: &ClientConn, signing: bool, what: &str) -> CoreResult<()> {
    if signing {
        sign_peer(core, &client.peer, what).await?;
    }
    Ok(())
}

fn answer(result: impl Serialize) -> CoreResult<Value> {
    Ok(serde_json::to_value(result)?)
}

fn project_indexed_roots(
    project: &sikemux_view::workspace::ProjectInfo,
) -> Vec<super::project_files::IndexedRoot> {
    let local = project.local_roots();
    if !local.is_empty() {
        return local
            .into_iter()
            .filter(|root| root.path.is_dir())
            .map(|root| super::project_files::IndexedRoot {
                name: root.name,
                path: root.path,
                kind: match root.kind {
                    sikemux_view::workspace::LocalRootKind::Repo => "repo",
                    sikemux_view::workspace::LocalRootKind::Folder => "folder",
                    sikemux_view::workspace::LocalRootKind::Project => "project",
                },
            })
            .collect();
    }
    if project.path.is_dir() {
        vec![super::project_files::IndexedRoot {
            name: project.name.clone(),
            path: project.path.clone(),
            kind: "library",
        }]
    } else {
        Vec::new()
    }
}

/// Where the person's own agent detection rules live.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestFolder {
    manifest_dir: Option<std::path::PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::access::{permit, Standing};

    #[test]
    fn remote_harness_install_and_sign_in_are_strictly_owner_only() {
        let peer = Peer::device("cloud", "teammate-or-device");
        let non_owner_full = Some(Standing {
            access: DeviceAccess::Full,
            owners: false,
            signs: true,
        });
        let owner_watch = Some(Standing {
            access: DeviceAccess::Watch,
            owners: true,
            signs: true,
        });
        let owner_full = Some(Standing {
            access: DeviceAccess::Full,
            owners: true,
            signs: true,
        });
        for method in [
            "installAgent",
            "agentSignIn",
            "agentSignInCode",
            "relaySignInCallback",
            "cancelAgentSignIn",
            "agentSignOut",
            "addAgentAccount",
            "saveAgentAccount",
            "removeAgentAccount",
            "selectAgentAccount",
            "syncSignInHarness",
        ] {
            let needs = row(method).needs;
            assert!(
                matches!(needs, Needs::Owner),
                "{method} must require Needs::Owner"
            );
            assert!(
                permit(&peer, None, needs).is_err(),
                "{method} must reject unpaired peers"
            );
            assert!(
                permit(&peer, non_owner_full, needs).is_err(),
                "{method} must reject non-owner / teammate peers"
            );
            assert!(
                permit(&peer, owner_watch, needs).is_err(),
                "{method} must reject watch-only devices"
            );
            assert!(
                permit(&peer, owner_full, needs).is_ok(),
                "{method} must permit owner full devices"
            );
        }
    }

    #[test]
    fn hosts_and_themes_allow_local_read_while_mutations_stay_app_only() {
        let setup = crate::server::access::Setup {
            signed_in: true,
            paired: true,
            app_signed: true,
        };
        let unpaired = Peer::device("cloud", "unpaired");
        for method in ["hosts", "themes"] {
            let entry = row(method);
            let rule = crate::server::access::Rule::new(entry.needs, entry.program, entry.signs);
            assert!(
                !rule.only_the_app(setup),
                "{method} must be readable by Peer::Local (TUI/CLI) without APP_ONLY refusal"
            );
            assert!(
                matches!(rule.needs, Needs::Watch),
                "{method} must still require Needs::Watch for remote devices"
            );
            assert!(
                permit(&unpaired, None, rule.needs).is_err(),
                "{method} must reject unpaired devices"
            );
        }
        for method in [
            "checkSshHost",
            "installHost",
            "hostSetup",
            "dismissHostSetup",
            "linkHost",
            "openOnHost",
            "moveChatToHost",
            "sendSession",
            "saveTheme",
            "deleteTheme",
        ] {
            let entry = row(method);
            let rule = crate::server::access::Rule::new(entry.needs, entry.program, entry.signs);
            assert!(
                rule.only_the_app(setup),
                "{method} must remain app-only for Peer::Local"
            );
        }
    }

    #[test]
    fn tailscale_share_and_funnel_mutations_are_human_only_owner_app_only() {
        let setup = crate::server::access::Setup {
            signed_in: true,
            paired: true,
            app_signed: true,
        };
        let peer = Peer::device("cloud", "device-a");
        let non_owner_full = Some(Standing {
            access: DeviceAccess::Full,
            owners: false,
            signs: true,
        });
        let owner_watch = Some(Standing {
            access: DeviceAccess::Watch,
            owners: true,
            signs: true,
        });
        let owner_full = Some(Standing {
            access: DeviceAccess::Full,
            owners: true,
            signs: true,
        });

        // Read-only listing allows Watch + local TUI/CLI read.
        let read_entry = row("tailscaleShares");
        let read_rule = crate::server::access::Rule::new(
            read_entry.needs,
            read_entry.program,
            read_entry.signs,
        );
        assert!(matches!(read_rule.needs, Needs::Watch));
        assert!(!read_rule.only_the_app(setup));

        // All share/Funnel mutations require Needs::Owner + App-only (never any_program / agents).
        for method in [
            "tailscaleShareStart",
            "tailscaleShareStop",
            "tailscaleFunnelStart",
            "tailscaleFunnelStop",
            "tailscaleAcknowledgeCertLog",
        ] {
            let entry = row(method);
            let rule = crate::server::access::Rule::new(entry.needs, entry.program, entry.signs);
            assert!(
                matches!(rule.needs, Needs::Owner),
                "{method} must require Needs::Owner"
            );
            assert!(
                rule.only_the_app(setup),
                "{method} must remain app-only for Peer::Local (human-only gate)"
            );
            assert!(
                permit(&peer, None, rule.needs).is_err(),
                "{method} must reject unpaired peers"
            );
            assert!(
                permit(&peer, non_owner_full, rule.needs).is_err(),
                "{method} must reject non-owner peers"
            );
            assert!(
                permit(&peer, owner_watch, rule.needs).is_err(),
                "{method} must reject watch-only devices"
            );
            assert!(
                permit(&peer, owner_full, rule.needs).is_ok(),
                "{method} must permit owner full devices"
            );
        }
    }

    #[test]
    fn vault_save_login_rpcs_are_strictly_owner_app_only_and_unlogged() {
        let setup = crate::server::access::Setup {
            signed_in: true,
            paired: true,
            app_signed: true,
        };
        let peer = Peer::device("cloud", "device-a");
        let non_owner_full = Some(Standing {
            access: DeviceAccess::Full,
            owners: false,
            signs: true,
        });
        let owner_watch = Some(Standing {
            access: DeviceAccess::Watch,
            owners: true,
            signs: true,
        });
        for method in [
            "vaultLoginMatch",
            "vaultLoginUpdate",
            "vaultNeverList",
            "vaultNeverSet",
        ] {
            let entry = row(method);
            let rule = crate::server::access::Rule::new(entry.needs, entry.program, entry.signs);
            assert!(
                matches!(rule.needs, Needs::Owner),
                "{method} must require Needs::Owner"
            );
            assert!(
                rule.only_the_app(setup),
                "{method} must remain app-only (never any_program / agent-callable)"
            );
            assert!(
                matches!(entry.counted, Counted::No),
                "{method} must not log password-bearing RPCs to activity log"
            );
            assert!(permit(&peer, None, rule.needs).is_err());
            assert!(permit(&peer, non_owner_full, rule.needs).is_err());
            assert!(permit(&peer, owner_watch, rule.needs).is_err());
        }
    }
}
