//! Asking the person before a non-bypass agent whose CLI does not prompt runs a command through
//! Sikemux.

use super::*;
use crate::agent_catalog;
use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrustedTask {
    pub project: String,
    pub cwd: String,
    pub command: String,
}

#[derive(Clone, Debug)]
pub(crate) struct TrustAsk {
    pub title: String,
    pub body: String,
    pub commands: Vec<TrustCommand>,
    pub confirm_label: String,
    pub grant: TrustedTask,
}

fn command_ask(
    core: &Core,
    agent_id: &str,
    project: &str,
    cwd: &str,
    label: &str,
    command: &str,
) -> TrustAsk {
    let who = (core.names().name(agent_id))
        .map_or_else(|| "this agent".to_owned(), |name| format!("@{name}"));
    TrustAsk {
        title: format!("Let {who} run this command?"),
        body: "The agent's chat asks before commands. Allowing one covers it in this project from now on.".into(),
        commands: vec![TrustCommand {
            label: label.to_owned(),
            command: command.to_owned(),
        }],
        confirm_label: "Run command".into(),
        grant: TrustedTask {
            project: project.to_owned(),
            cwd: cwd.to_owned(),
            command: command.to_owned(),
        },
    }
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

/// Whether `agent_id` may have the core run `command` in `dir`, asking the person when its
/// own CLI would not.
pub(crate) async fn command_allowed(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    dir: &str,
    command: &str,
) -> bool {
    let Some(agent_id) = unasked(core, Some(agent_id)) else {
        return true;
    };
    let ask = command_ask(core, agent_id, project, dir, "Check", command);
    core.tasks().trusts(&ask.grant) || ask_person(core, project, ask, None).await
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
        if core.tasks().trusts(&grant) {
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
    core.tasks().state.locked().asking.remove(&id);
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
    let asked = core
        .tasks()
        .state
        .locked()
        .asking
        .remove(id)
        .ok_or("Nothing waits on that answer any more")?;
    if trust {
        core.tasks().grant(asked.ask.grant, answered_by);
        core.changed(What::ReadIn(Topic::Tasks, Some(&asked.project), None));
    } else if let Some(execution_id) = &asked.execution_id {
        core.harness()
            .launch_failed(execution_id, "Command was not approved");
    }
    core.harness().changed();
    Ok(())
}
