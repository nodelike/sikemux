//! Asking the person before a non-bypass agent whose CLI does not prompt runs a command through
//! Sikemux.

use super::*;
use crate::agent_catalog;
use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::net::IpAddr;

pub(crate) const MAX_LOOPBACK_PORTS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrustedTask {
    pub project: String,
    pub cwd: String,
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrustedLoopbackPort {
    pub project: String,
    pub port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TrustGrant {
    Command(TrustedTask),
    LoopbackPorts { project: String, ports: Vec<u16> },
    UncontainedOnce { execution_id: String },
}

#[derive(Clone, Debug)]
pub(crate) struct TrustAsk {
    pub title: String,
    pub body: String,
    pub commands: Vec<TrustCommand>,
    pub confirm_label: String,
    pub grant: TrustGrant,
    /// When true, approval applies only to this single execution and is never persisted.
    pub one_shot: bool,
}

fn agent_label(core: &Core, agent_id: &str) -> String {
    (core.names().name(agent_id)).map_or_else(|| "this agent".to_owned(), |name| format!("@{name}"))
}

fn project_label(core: &Core, main_project: &str) -> String {
    core.workspaces()
        .project_info(main_project)
        .map(|project| project.name)
        .or_else(|| {
            Path::new(main_project)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| main_project.to_owned())
}

fn command_ask(
    core: &Core,
    agent_id: &str,
    project: &str,
    cwd: &str,
    label: &str,
    command: &str,
) -> TrustAsk {
    let who = agent_label(core, agent_id);
    TrustAsk {
        title: format!("Let {who} run this command?"),
        body: "The agent's chat asks before commands. Allowing one covers it in this project from now on.".into(),
        commands: vec![TrustCommand {
            label: label.to_owned(),
            command: command.to_owned(),
        }],
        confirm_label: "Run command".into(),
        grant: TrustGrant::Command(TrustedTask {
            project: project.to_owned(),
            cwd: cwd.to_owned(),
            command: command.to_owned(),
        }),
        one_shot: false,
    }
}

fn policy_command_ask(
    core: &Core,
    agent_id: &str,
    project: &str,
    cwd: &str,
    label: &str,
    command: &str,
    reason: &str,
) -> TrustAsk {
    let who = agent_label(core, agent_id);
    TrustAsk {
        title: format!("Approve command for {who}?"),
        body: format!("{reason} Explicit one-time approval is required to run it."),
        commands: vec![TrustCommand {
            label: label.to_owned(),
            command: command.to_owned(),
        }],
        confirm_label: "Run once".into(),
        grant: TrustGrant::Command(TrustedTask {
            project: project.to_owned(),
            cwd: cwd.to_owned(),
            command: command.to_owned(),
        }),
        one_shot: true,
    }
}

fn saved_db_labels_for_ports(core: &Core, ports: &[u16]) -> HashMap<u16, String> {
    let Some(data_dir) = core.config().data_dir.as_deref() else {
        return HashMap::new();
    };
    let path = data_dir
        .join("plugins")
        .join("sikemux.database")
        .join("profiles.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return HashMap::new();
    };
    let Some(profiles) = parsed.get("profiles").and_then(Value::as_array) else {
        return HashMap::new();
    };
    let mut labels = HashMap::new();
    for profile in profiles {
        let Some(engine) = profile.get("engine").and_then(Value::as_str) else {
            continue;
        };
        let default_port = match engine {
            "postgres" => 5432u16,
            "mysql" => 3306u16,
            _ => continue,
        };
        let Some(host) = profile.get("host").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let is_loopback = host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if !is_loopback {
            continue;
        }
        let port = profile
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .unwrap_or(default_port);
        if !ports.contains(&port) {
            continue;
        }
        let Some(name) = profile
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        labels.entry(port).or_insert_with(|| name.to_owned());
    }
    labels
}

fn loopback_ports_ask(
    core: &Core,
    agent_id: &str,
    main_project: &str,
    task: &Definition,
    ports: Vec<u16>,
) -> TrustAsk {
    let who = agent_label(core, agent_id);
    let project_name = project_label(core, main_project);
    let ports_text = ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let db_labels = saved_db_labels_for_ports(core, &ports);
    let targets = ports
        .iter()
        .map(|port| match db_labels.get(port) {
            Some(label) => format!("localhost:{port} ({label})"),
            None => format!("localhost:{port}"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    TrustAsk {
        title: format!("Allow {who} in {project_name} to reach localhost:{ports_text}?"),
        body: format!(
            "Allows sandboxed processes in {project_name} to connect to {targets}. Saved for this project; the process stays inside the sandbox."
        ),
        commands: vec![TrustCommand {
            label: task.label.clone(),
            command: task.command.clone(),
        }],
        confirm_label: "Allow localhost".into(),
        grant: TrustGrant::LoopbackPorts {
            project: main_project.to_owned(),
            ports,
        },
        one_shot: false,
    }
}

fn uncontained_once_ask(
    core: &Core,
    agent_id: &str,
    execution_id: &str,
    task: &Definition,
) -> TrustAsk {
    let who = agent_label(core, agent_id);
    TrustAsk {
        title: format!("Let {who} run this command outside the sandbox?"),
        body: "Runs outside the sandbox with your full local network and filesystem access (one-time approval, never saved).".into(),
        commands: vec![
            TrustCommand {
                label: task.label.clone(),
                command: task.command.clone(),
            },
            TrustCommand {
                label: "Directory".into(),
                command: task.cwd.to_string_lossy().into_owned(),
            },
        ],
        confirm_label: "Run uncontained once".into(),
        grant: TrustGrant::UncontainedOnce {
            execution_id: execution_id.to_owned(),
        },
        one_shot: true,
    }
}

pub(crate) fn validate_loopback_ports_with_own_ports(
    ports: &[u16],
    own_ports: Option<&HashSet<u16>>,
) -> Result<(), String> {
    if ports.is_empty() || ports.len() > MAX_LOOPBACK_PORTS {
        return Err(format!(
            "loopbackPorts must contain between 1 and {MAX_LOOPBACK_PORTS} unique ports"
        ));
    }
    if ports.iter().any(|&port| port == 0 || port == 53) {
        return Err("loopbackPorts cannot include port 0 or DNS port 53".into());
    }
    let Some(core_ports) = own_ports else {
        return Err(
            "Cannot verify Sikemux internal ports right now; refusing loopbackPorts fail-closed"
                .into(),
        );
    };
    if let Some(&forbidden) = ports.iter().find(|port| core_ports.contains(port)) {
        return Err(format!(
            "Port {forbidden} belongs to Sikemux itself and cannot be opened via loopbackPorts"
        ));
    }
    Ok(())
}

/// Validates `loopbackPorts` and `uncontained` synchronously before creating a run or trust ask.
pub(crate) fn validate_containment_request(
    core: &Core,
    cwd: &Path,
    agent_id: Option<&str>,
    loopback_ports: &[u16],
    uncontained: bool,
) -> Result<(), String> {
    if !loopback_ports.is_empty() && uncontained {
        return Err("Pass either loopbackPorts or uncontained, not both".into());
    }
    if loopback_ports.is_empty() && !uncontained {
        return Ok(());
    }
    if !loopback_ports.is_empty() {
        validate_loopback_ports_with_own_ports(loopback_ports, ports::own_ports().as_ref())?;
    }
    let Some(agent_id) = agent_id else {
        return Ok(());
    };
    let org_policy = crate::server::yolo_policy::resolve_for_cwd(core, cwd)
        .or_else(|| crate::server::yolo_policy::resolve_for_agent(core, agent_id))
        .unwrap_or_default();
    let taint = core.space().taint().state(agent_id);
    let env_override = std::env::var("SIKEMUX_SANDBOX").ok();
    let desired = crate::server::launching::desired_sandbox_mode(
        &org_policy,
        &taint,
        env_override.as_deref(),
    );

    if !loopback_ports.is_empty() {
        if taint.external_chat.is_some() {
            return Err("External-chat tainted agents cannot request loopbackPorts".into());
        }
        if let Some(reason) = crate::server::launching::org_blocks_loopback_ports(&org_policy) {
            return Err(reason.into());
        }
        if desired == Some(sikemux_sandbox::SandboxMode::ReadOnly) {
            return Err("Read-only sandbox mode forbids loopbackPorts".into());
        }
    } else if uncontained {
        if taint.external_chat.is_some() {
            return Err("External-chat tainted agents cannot request uncontained launches".into());
        }
        if let Some(reason) = crate::server::launching::org_blocks_uncontained(&org_policy) {
            return Err(reason.into());
        }
    }
    Ok(())
}

/// Returns the trust ask needed for `loopbackPorts` or `uncontained: true`, if containment
/// applies and human approval is still required.
pub(super) fn containment_trust_for(
    core: &Core,
    project: &Path,
    task: &Definition,
    run: &Run,
) -> Result<Option<TrustAsk>, String> {
    validate_containment_request(
        core,
        &task.cwd,
        run.agent_id.as_deref(),
        &run.loopback_ports,
        run.uncontained,
    )?;
    if run.loopback_ports.is_empty() && !run.uncontained {
        return Ok(None);
    }
    let Some(agent_id) = run.agent_id.as_deref() else {
        return Ok(None);
    };
    let org_policy = crate::server::yolo_policy::resolve_for_cwd(core, &task.cwd)
        .or_else(|| crate::server::yolo_policy::resolve_for_agent(core, agent_id))
        .unwrap_or_default();
    let taint = core.space().taint().state(agent_id);
    let env_override = std::env::var("SIKEMUX_SANDBOX").ok();
    if crate::server::launching::desired_sandbox_mode(&org_policy, &taint, env_override.as_deref())
        .is_none()
    {
        return Ok(None);
    }

    if !run.loopback_ports.is_empty() {
        let main_project = main_project_root(core, project, &task.cwd);
        let missing: Vec<u16> = run
            .loopback_ports
            .iter()
            .copied()
            .filter(|port| !core.tasks().trusts_loopback_port(&main_project, *port))
            .collect();
        if missing.is_empty() {
            return Ok(None);
        }
        return Ok(Some(loopback_ports_ask(
            core,
            agent_id,
            &main_project,
            task,
            missing,
        )));
    }

    Ok(Some(uncontained_once_ask(
        core,
        agent_id,
        &run.execution_id,
        task,
    )))
}

/// The mode the agent runs in now; its chat knows of a change first.
fn mode_of(core: &Core, agent_id: &str) -> Option<PermissionMode> {
    match core.chats().get(agent_id) {
        Some(chat) => Some(chat.current_now().permission_mode),
        None => (core.workspaces().run_of(agent_id)).map(|run| run.permission_mode),
    }
}

/// The person let this agent run anything, so its tasks skip the trust question, unless an
/// org autonomy policy disallows bypass mode.
pub(super) fn bypasses(core: &Core, agent_id: Option<&str>) -> bool {
    let Some(agent_id) = agent_id else {
        return false;
    };
    mode_of(core, agent_id) == Some(PermissionMode::Bypass)
        && crate::server::yolo_policy::allows_bypass_for_agent(
            core,
            agent_id,
            sikemux_drivers::policy::ActionScope::Internal,
        )
}

/// The agent when its chat asks before commands but its CLI lets Sikemux's tools run one unasked.
fn unasked<'a>(core: &Core, agent_id: Option<&'a str>) -> Option<&'a str> {
    let agent_id = agent_id?;
    let chat = core.chats().get(agent_id)?;
    let driver = agent_catalog::agent(chat.provider())?.chat.as_ref()?;
    (!driver.asks_before_tools() && !bypasses(core, Some(agent_id))).then_some(agent_id)
}

/// Whether `agent_id` may have the core run `command` in `dir`, enforcing org
/// `maxAutonomousShellRisk` first (one-shot escalation) and otherwise asking the person when
/// its own CLI would not.
pub(crate) async fn command_allowed(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    dir: &str,
    command: &str,
) -> bool {
    let decision = crate::server::yolo_policy::check_shell_command_for_agent(
        core,
        Some(agent_id),
        Path::new(dir),
        command,
    );
    if let Some(reason) = decision.denied_reason() {
        let ask = policy_command_ask(core, agent_id, project, dir, "Check", command, reason);
        return ask_person(core, project, ask, None).await;
    }
    let Some(agent_id) = unasked(core, Some(agent_id)) else {
        return true;
    };
    let ask = command_ask(core, agent_id, project, dir, "Check", command);
    core.tasks().trusts(&ask.grant) || ask_person(core, project, ask, None).await
}

/// Returns a one-shot approval ask and refusal reason when an autonomous agent tries to launch
/// a task whose command exceeds the org's `maxAutonomousShellRisk` cap.
pub(super) fn policy_trust_for(
    core: &Core,
    project: &Path,
    task: &Definition,
    agent_id: Option<&str>,
) -> Option<(TrustAsk, String)> {
    let agent_id = agent_id?;
    let decision = crate::server::yolo_policy::check_shell_command_for_agent(
        core,
        Some(agent_id),
        &task.cwd,
        &task.command,
    );
    let reason = decision.denied_reason()?.to_owned();
    let ask = policy_command_ask(
        core,
        agent_id,
        &project.to_string_lossy(),
        &task.cwd.to_string_lossy(),
        &task.label,
        &task.command,
        &reason,
    );
    Some((ask, reason))
}

pub(super) fn trust_for(
    core: &Core,
    project: &Path,
    task: &Definition,
    agent_id: Option<&str>,
) -> Option<TrustAsk> {
    match task.source {
        Source::Project | Source::Personal => None,
        Source::Detected | Source::Rerun | Source::Command => {
            let ask = command_ask(
                core,
                unasked(core, agent_id)?,
                &project.to_string_lossy(),
                &task.cwd.to_string_lossy(),
                &task.label,
                &task.command,
            );
            (!core.tasks().trusts(&ask.grant)).then_some(ask)
        }
    }
}

/// Puts `ask` to the person and waits for the answer. False when they
/// refused, the run waiting on it was stopped, or nobody answered in time.
pub(crate) async fn ask_person(
    core: &Arc<Core>,
    project: &str,
    ask: TrustAsk,
    execution_id: Option<&str>,
) -> bool {
    let id = uuid::Uuid::new_v4().to_string();
    let grant = ask.grant.clone();
    let one_shot = ask.one_shot;
    core.tasks().state.locked().asking.insert(
        id.clone(),
        Asked {
            id: id.clone(),
            project: project.to_owned(),
            execution_id: execution_id.map(str::to_owned),
            ask,
        },
    );
    if let Some(execution_id) = execution_id {
        core.harness().awaiting_trust(execution_id);
    }
    core.changed(What::Read(Topic::Trust));
    let until = Instant::now() + TRUST_WAIT;
    let answer = loop {
        let mut changed = core.harness().subscribe();
        if one_shot {
            if core.tasks().state.locked().one_shot_approved.remove(&id) {
                break true;
            }
        } else if core.tasks().trusts(&grant) {
            break true;
        }
        let waiting = core.tasks().state.locked().asking.contains_key(&id)
            && execution_id.is_none_or(|execution_id| {
                core.harness()
                    .run_of(execution_id)
                    .is_some_and(|run| run.status.is_active())
            });
        if !waiting || Instant::now() >= until {
            break false;
        }
        tokio::select! {
            _ = changed.changed() => {}
            _ = tokio::time::sleep_until(until) => {}
        }
    };
    {
        let mut state = core.tasks().state.locked();
        state.asking.remove(&id);
        state.one_shot_approved.remove(&id);
    }
    core.changed(What::Read(Topic::Trust));
    answer
}

pub(crate) fn asks(core: &Core) -> Vec<TrustQuestion> {
    (core.tasks().state.locked().asking.values())
        .map(|asked| TrustQuestion {
            id: asked.id.clone(),
            project: asked.project.clone(),
            execution_id: asked.execution_id.clone(),
            title: asked.ask.title.clone(),
            body: asked.ask.body.clone(),
            commands: asked.ask.commands.clone(),
            confirm_label: asked.ask.confirm_label.clone(),
        })
        .collect()
}

/// The person answers a trust question, from `answered_by` when it is another device.
pub(crate) fn answer_trust(
    core: &Core,
    id: &str,
    trust: bool,
    answered_by: Option<String>,
) -> CoreResult<()> {
    let (asked, save) = {
        let mut state = core.tasks().state.locked();
        let asked = state
            .asking
            .remove(id)
            .ok_or("Nothing waits on that answer any more")?;
        let save = if trust {
            if asked.ask.one_shot {
                state.one_shot_approved.insert(asked.id.clone());
                if let TrustGrant::UncontainedOnce { ref execution_id } = asked.ask.grant {
                    state.uncontained_once.insert(execution_id.clone());
                }
                None
            } else {
                core.tasks()
                    .grant_locked(&mut state, asked.ask.grant.clone(), answered_by)
            }
        } else {
            None
        };
        (asked, save)
    };
    if trust {
        if let Some(save) = save {
            save.write_blocking();
        }
        if !asked.ask.one_shot {
            core.changed(What::ReadIn(Topic::Tasks, Some(&asked.project), None));
        }
    } else if let Some(execution_id) = &asked.execution_id {
        let reason = match &asked.ask.grant {
            TrustGrant::Command(_) => "Command was not approved",
            TrustGrant::LoopbackPorts { .. } => "Localhost port access was not approved",
            TrustGrant::UncontainedOnce { .. } => "Uncontained launch was not approved",
        };
        core.harness().launch_failed(execution_id, reason);
    }
    core.harness().changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::workspace::SpaceInfo;

    use super::*;
    use crate::server::account::OrgAutonomyPolicyRecord;
    use crate::server::workspace::AddProjectParamsExt;

    #[tokio::test(flavor = "multi_thread")]
    async fn org_shell_risk_escalation_is_one_shot_and_never_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project_dir = dir.path().join("acme-repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        core.account().stand_in(AccountInfo {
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
        let mut map = HashMap::new();
        map.insert(
            "org-acme".to_owned(),
            OrgAutonomyPolicyRecord {
                org_id: "org-acme".into(),
                org_name: "Acme".into(),
                yolo_mode: Some("allowed".into()),
                max_autonomous_shell_risk: Some("read_only".into()),
                ..OrgAutonomyPolicyRecord::default()
            },
        );
        core.account().set_autonomy_policies(map);
        core.account().set_orgs_policy_reachable(true);

        let project =
            crate::server::workspace::add_project(&core, AddProjectParams::at(project_dir.clone()))
                .await
                .unwrap();
        crate::server::workspace::set_spaces(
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
        .unwrap();
        crate::server::workspace::update_project(
            &core,
            UpdateProjectParams::space(project.id, Some("space-acme".into())),
        )
        .unwrap();

        let task = Definition {
            id: "build".into(),
            label: "Build".into(),
            command: "cargo build".into(),
            cwd: project.path.clone(),
            env: Vec::new(),
            source: Source::Project,
            java: None,
            needs: Vec::new(),
        };

        // Human-initiated task (agent_id == None) is not blocked by autonomous shell cap.
        assert!(policy_trust_for(&core, &project.path, &task, None).is_none());

        // Agent-initiated task exceeding read_only produces a one-shot TrustAsk even on Source::Project.
        let (ask, reason) = policy_trust_for(&core, &project.path, &task, Some("agent-1"))
            .expect("over-cap command must require one-shot approval");
        assert!(ask.one_shot);
        assert!(reason.contains("read_only"));

        let grant = ask.grant.clone();
        let core_bg = core.clone();
        let project_str = project.path.to_string_lossy().into_owned();
        let waiter =
            tokio::spawn(async move { ask_person(&core_bg, &project_str, ask, None).await });

        let ask_id = loop {
            if let Some(found) = asks(&core).into_iter().next() {
                break found.id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        answer_trust(&core, &ask_id, true, None).unwrap();
        assert!(waiter.await.unwrap());

        // Must never persist into task-trust.json.
        assert!(!core.tasks().trusts(&grant));
    }
}
