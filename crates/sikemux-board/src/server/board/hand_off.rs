//! Hand off: the person gives what they typed to an agent that works on it
//! alone, in a checkout of its own and out of sight, tracked as a card on the
//! board.

use crate::server::board_above::AutoWorker;
use crate::server::board_state::BoardParts;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;

use super::{add_card, claim_card, project_at, taken_up, Adding, By, TriggerCard};
use crate::server::connection::blocking;
use crate::server::names::Starting;
use crate::server::worktree::agent::{self, Unclaimed};
use crate::server::worktree::{self, AgentWorktree};
use crate::server::{chat, workspace, Core};
use sikemux_wire::protocol::{ChatContext, Event, PermissionMode, FOR_AGENT_URI};

/// The agent started and the card it holds, before it is sent its task.
struct Started {
    project: String,
    card: u64,
    checkout: AgentWorktree,
    cwd: std::path::PathBuf,
}

/// The card a handed-off agent holds from the start.
#[derive(Serialize, Deserialize)]
pub struct HeldCard {
    project: String,
    title: String,
    #[serde(default)]
    details: String,
    agent: String,
}

fn held_card(core: &Arc<Core>, held: HeldCard) -> Result<u64, String> {
    let adding = Adding {
        title: held.title,
        details: held.details,
        ..Adding::default()
    };
    add_card(core, &held.project, &By::Person, adding, Some(&held.agent)).map(|(card, _)| card)
}

/// A linked host handed work to one of its agents: its card goes on the board this host keeps.
pub async fn person_held_card(core: &Arc<Core>, mut held: HeldCard) -> Result<u64, String> {
    let core = core.clone();
    blocking(move || {
        held.project = project_at(&core, &held.project)?;
        Ok(held_card(&core, held)?)
    })
    .await
    .map_err(|error| error.to_string())
}

/// Takes a trigger's firing on to the agent of the card it went to: a new one for a card nobody
/// holds, else the card's own, reopened when it has closed.
pub async fn carry(core: Arc<Core>, project: String, went: TriggerCard) {
    let (card, task) = match went {
        TriggerCard::Kept => return,
        TriggerCard::TakeUp { card, task } => (card, task),
        TriggerCard::Owner {
            card,
            agent,
            text,
            task,
        } => {
            let note = "Sent by a trigger the person set up for the board, about a card you held.";
            let reached =
                (core.board_above().messages_reopening)(&core, agent.clone(), text, note.into())
                    .await;
            match reached {
                Some(reached) => {
                    if reached != agent {
                        let _ = claim_card(&core, &project, &reached, card);
                    }
                    taken_up(&core, &project, card);
                    return;
                }
                None => (card, task),
            }
        }
    };
    take_up(core, project, card, task).await
}

pub fn auto_trigger_role(title: &str) -> &'static str {
    let lower = title.trim().to_ascii_lowercase();
    let fast = [
        "pr-fan",
        "ci-fan",
        "sentry",
        "triage",
        "alert",
        "webhook",
        "pull request event",
        "red ci",
        "ci fail",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if fast {
        "fast"
    } else {
        "deep"
    }
}

pub async fn resolve_auto_worker(
    core: &Arc<Core>,
    project: &str,
    task: &str,
) -> Option<AutoWorker> {
    let title = task.lines().next().unwrap_or("");
    let role = auto_trigger_role(title);
    let canonical = project_at(core, project).unwrap_or_else(|_| project.to_owned());
    (core.board_above().resolve_auto_worker)(core, &canonical, Path::new(&canonical), role).await
}

/// Starts an agent in a checkout of its own on card `card` of `project`, which a trigger added
/// and nobody holds, and sends it the card's title and details as its task.
async fn take_up(core: Arc<Core>, project: String, card: u64, task: String) {
    workspace::launchers_known(&core).await;
    let worker = match resolve_auto_worker(&core, &project, &task).await {
        Some(picked) => Worker {
            project: project.clone(),
            launcher: Some(picked.launcher),
            provider: picked.provider,
            model: picked.model,
            permission_mode: None,
            effort: picked.effort,
        },
        None => Worker {
            project: project.clone(),
            launcher: None,
            provider: None,
            model: None,
            permission_mode: None,
            effort: None,
        },
    };
    let started = start_worker(&core, worker, task.clone(), move |core, project, agent| {
        claim_card(core, project, agent, card).map(|_| card)
    })
    .await;
    taken_up(&core, &project, card);
    let note = format!("Sent by a trigger the person set up for the board, as the task of card #{card}; not typed by them now.");
    let letter = (core.board_above().trigger_letter)(task, note);
    match started {
        Ok((agent, started)) => {
            hand_task(
                &core,
                &agent,
                started,
                letter,
                Vec::new(),
                chat::Whose::NOT_PERSON,
            )
            .await
        }
        Err(error) => eprintln!("sikemux core: no agent took up card #{card}: {error}"),
    }
}

/// Wakes a standing work's seat agent (reopening it when closed) or spawns a fresh work-scoped
/// worker via `cut_or_snapshot_with` (so both git repos and repo-optional `ws:<uuid>` projects
/// work cleanly), binding `run_id` in the sidecar run ledger. `before_prompt` runs on the target
/// agent ID before any prompt is delivered so untrusted-source taint is set without a race.
#[allow(clippy::too_many_arguments)]
pub async fn take_up_standing(
    core: Arc<Core>,
    project: String,
    key: String,
    work_id: u64,
    run_id: String,
    prompt: String,
    standing_seat: Option<String>,
    before_prompt: impl Fn(&Core, &str) + Send,
) -> Result<String, String> {
    let prompt = match core.boards().working_state.render_prompt_context(
        &key,
        work_id,
        sikemux_process::clock::epoch_ms(),
    ) {
        Some(context) => format!("{context}\n\n{prompt}"),
        None => prompt,
    };
    let note = format!(
        "Sent by a standing work trigger for work #{work_id} (run {run_id}); not typed by the person now."
    );
    if let Some(seat) = standing_seat {
        before_prompt(&core, &seat);
        if let Some(reached) = (core.board_above().messages_reopening)(
            &core,
            seat.clone(),
            prompt.clone(),
            note.clone(),
        )
        .await
        {
            if reached != seat {
                before_prompt(&core, &reached);
            }
            if let Some(chat) = core.chats().get(&reached) {
                chat.mark_persistent();
            }
            let _ = core
                .boards()
                .runs
                .bind_agent(&key, &project, work_id, &run_id, &reached);
            let (root_id, max_usd) = super::verifier::work_budget_target(&core, &project, work_id)
                .unwrap_or((work_id, None));
            (core.board_above().swarm_bind_agent_work)(&core, &reached, &project, root_id, max_usd);
            super::record_standing_seat(&core, &project, work_id, &reached);
            return Ok(reached);
        }
    }

    workspace::launchers_known(&core).await;
    let worker = match resolve_auto_worker(&core, &project, &prompt).await {
        Some(picked) => Worker {
            project: project.clone(),
            launcher: Some(picked.launcher),
            provider: picked.provider,
            model: picked.model,
            permission_mode: None,
            effort: picked.effort,
        },
        None => Worker {
            project: project.clone(),
            launcher: None,
            provider: None,
            model: None,
            permission_mode: None,
            effort: None,
        },
    };
    let (agent, started) = start_worker(
        &core,
        worker,
        prompt.clone(),
        move |core, project, agent| {
            super::record_standing_seat(core, project, work_id, agent);
            Ok(work_id)
        },
    )
    .await?;
    before_prompt(&core, &agent);
    if let Some(chat) = core.chats().get(&agent) {
        chat.mark_persistent();
    }
    let _ = core
        .boards()
        .runs
        .bind_agent(&key, &project, work_id, &run_id, &agent);
    let (root_id, max_usd) =
        super::verifier::work_budget_target(&core, &project, work_id).unwrap_or((work_id, None));
    (core.board_above().swarm_bind_agent_work)(&core, &agent, &project, root_id, max_usd);
    let letter = (core.board_above().trigger_letter)(prompt, note);
    hand_task(
        &core,
        &agent,
        started,
        letter,
        Vec::new(),
        chat::Whose::NOT_PERSON,
    )
    .await;
    Ok(agent)
}

/// The agent to start: in which project, and on what.
struct Worker {
    project: String,
    launcher: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    permission_mode: Option<PermissionMode>,
    effort: Option<String>,
}

/// Starts an agent in a checkout of its own, cut from where the project is now, with the branch
/// named after `text`, and puts it on the card `place` answers with. Answers with the agent.
async fn start_worker(
    core: &Arc<Core>,
    worker: Worker,
    text: String,
    place: impl FnOnce(&Arc<Core>, &str, &str) -> Result<u64, String> + Send + 'static,
) -> Result<(String, Started), String> {
    workspace::launchers_known(core).await;
    let agent = crate::server::names::new_agent_id();
    let started = {
        let (core, agent) = (core.clone(), agent.clone());
        blocking(move || {
            let project = project_at(&core, &worker.project)?;
            let folder = Path::new(&project);
            let (checkout, cwd) =
                agent::cut_or_snapshot_with(folder, folder, &worktree::branch_for(&text), false)?;
            let mut unclaimed = Unclaimed(Some(checkout.clone()));
            let (mut launch, launcher, notice) = super::launch_own(
                &core,
                worker.launcher.as_deref(),
                &cwd,
                worker.provider.as_deref(),
                worker.model,
                worker.permission_mode,
                "in the start box's agent menu",
            )?;
            launch.effort = worker.effort;
            core.names().give(
                Starting {
                    agent_id: &agent,
                    project: project.clone(),
                    provider: Some(&launch.provider),
                    resume_id: None,
                },
                core.open_agents(),
            );
            launch.agent_id = agent.clone();
            let starting = chat::Starting {
                waits_for_person: false,
                briefed: false,
                notice,
            };
            let chat = chat::begin_as(&core, launch, None, Some(launcher), starting)
                .inspect_err(|_| core.names().forget(&agent))?;
            let mut kept = checkout.clone();
            crate::server::ports::checkout::claim(&core, &mut kept);
            let placed = core
                .workspaces()
                .edit_agent(&agent, |worker| worker.worktree = Some(kept))
                .map_err(|error| error.to_string())
                .and_then(|_| place(&core, &project, &agent));
            let card = match placed {
                Ok(card) => card,
                Err(error) => {
                    let _ = workspace::close_agent(&core, agent);
                    return Err(error.into());
                }
            };
            unclaimed.0 = None;
            agent::warm_up(&checkout);
            core.changed(What::Event(&Event::ChatBegun {
                chat: Box::new(chat.info()),
            }));
            core.changed(What::View);
            Ok(Started {
                project,
                card,
                checkout,
                cwd,
            })
        })
        .await
        .map_err(|error| error.to_string())?
    };
    Ok((agent, started))
}

/// Sets up the agent's checkout as the project asks, then sends it `text`, marked as the
/// person's, with how its work is landed.
async fn hand_task(
    core: &Arc<Core>,
    agent: &str,
    started: Started,
    text: String,
    files: Vec<String>,
    whose: chat::Whose,
) {
    let Started {
        project,
        card,
        checkout,
        cwd,
    } = started;
    let title = (core.boards().state.locked().of(&project))
        .and_then(|board| board.card(card).ok())
        .map(|held| held.title.clone());
    workspace::retitle(core, agent, title, true);
    let set_up = agent::set_up(core, &checkout.repo, &cwd).await;
    let base = checkout.base.as_deref().unwrap_or("the project's branch");
    let is_git = checkout.repo.join(".git").exists();
    let is_snapshot = worktree::snapshot::is_snapshot(&checkout.path);
    let mut message = if is_snapshot {
        format!(
            "This is card #{card} on the project's board, which you hold. You work on it alone, in an isolated workspace snapshot ({}) copied from the project folder, and nobody watches this chat: if you need me, ask with ask.",
            checkout.branch
        )
    } else {
        format!(
            "This is card #{card} on the project's board, which you hold. You work on it alone, in a checkout of your own on branch {} cut from {base}, and nobody watches this chat: if you need me, ask with ask.",
            checkout.branch
        )
    };
    if let Some(error) = set_up {
        message.push_str(&format!(
            "\n\nYour workspace setup did not all finish: {error}"
        ));
    }
    if is_snapshot {
        message.push_str(&format!(
            "\n\nWhen it is done, save your outputs in the workspace (if you changed files in this snapshot, sync them back with git_commit land true; otherwise skip it), then close the work item with {}.",
            sikemux_base::cli::tool_hints::WORK_CLOSE,
        ));
    } else if is_git {
        message.push_str(&format!(
            "\n\nWhen it is done, if you made code or file changes, commit them with git_commit and land them on {base} with land true; otherwise leave the branch clean, and close the work item with {}.",
            sikemux_base::cli::tool_hints::WORK_CLOSE,
        ));
    } else {
        message.push_str(&format!(
            "\n\nWhen it is done, save your deliverable or output in the workspace, then close the work item with {}.",
            sikemux_base::cli::tool_hints::WORK_CLOSE,
        ));
    }
    if let Some(chat) = core.chats().get(agent) {
        chat.take_brief();
    }
    if let Some(brief) = (core.board_above().memory_brief)(core, agent, Some(&text)) {
        message.push_str(&format!("\n\n{brief}"));
    }
    let tracking = ChatContext {
        uri: format!("{FOR_AGENT_URI}card-{card}"),
        title: format!("Card #{card}"),
        text: message,
    };
    if let Err(error) = chat::prompt(core, agent, None, text, files, vec![tracking], whose) {
        eprintln!("sikemux core: the agent handed card #{card} never got its task: {error}");
    }
}
