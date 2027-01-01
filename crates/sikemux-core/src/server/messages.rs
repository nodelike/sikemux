//! What `agent_list` and `agent_send` answer: the agents running here, and
//! messages between them. A message reaches an agent as text marked as coming
//! from the agent that sent it, so it can never answer a permission request.
//! A busy chat takes it into its turn when it can; an agent that cannot gets
//! the messages waiting for it together once its turn ends.

pub(crate) use super::names::{at_name, at_name_now, called, called_now};
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
pub use sikemux_calls::messages::{AgentMessagesParams, MessageKind};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::cli::protocol::HarnessRequest;

use self::log::{MessageEntry, MessageOutcome};
use super::chat::{self, Delivery};
use super::connection::blocking;
use super::roster::{listed, resolve_for_with_grant, AccessMode, Listed, Reach, SpaceAccessGrant};
use super::{Core, CoreResult};

mod delivery;
mod format;
pub(crate) mod group;
#[cfg(test)]
mod group_tests;
pub mod log;
mod mailbox;
mod reports;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use delivery::waiting_texts;
pub(crate) use delivery::{
    drop_waiting, from_person, person_wrote, prompt_settled, prompt_taken, seed, settle, used_tool,
    worked,
};
#[cfg(test)]
pub(crate) use format::with_brief_and_tail;
pub(crate) use format::{
    sanitize_closing_tag, sanitize_external_body, task, task_with_tail,
    wrap_external_agent_message, Answered, Answering, Carried, ExternalMessageFrame, Sender,
};
pub(crate) use mailbox::Mailbox;
pub(crate) use reports::{
    calm_reports, recheck_calm_for_child, report, report_as, report_calm, report_ci, report_land,
    report_left, reported_at, siblings_busy,
};

pub(crate) use delivery::capacity_available;
use delivery::{deliver, deliver_as};
use format::{letter_from, note_open_calls, wrapped, Letter};
#[cfg(test)]
use mailbox::CalmWait;
use mailbox::{Origin, Queued};

pub(super) const FILE: &str = "agent-mailbox.json";
/// The mark on the task an agent in a terminal waits to take.
pub(crate) const TASK: &str = "task";
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_WHY_BYTES: usize = 8 * 1024;
pub(super) const MAX_WAITING: usize = 10;
const HOSTS_NOTE: &str =
    "Sent by Sikemux about a teammate on another host, not by the person or another agent.";
/// The same text to the same agent again within this long is dropped.
pub(super) const REPEAT_WINDOW_MS: u64 = 2 * 60 * 1000;
/// Two agents answering each other forever stop here.
pub(super) const PAIR_WINDOW_MS: u64 = 10 * 60 * 1000;
pub(super) const PAIR_LIMIT: usize = 30;
/// Two agents that have exchanged this many messages, both ways, with
/// neither doing anything else in between, have their messages to each other
/// held for the person.
pub(super) const LOOP_MESSAGES: usize = 4;
/// Cross-project peer consult chain depth cap (`1` = consult ask, `2` = terminal reply).
pub(super) const MAX_CONSULT_HOPS: u8 = 2;
pub(super) const CONSULT_HOP_WINDOW_MS: u64 = PAIR_WINDOW_MS;
/// The messages held between one pair of agents.
pub(super) const MAX_HELD: usize = 10;
/// The tools that only talk to other agents, so calling them is no other work.
pub(super) const MESSAGING_TOOLS: [&str; 5] = [
    "message",
    "worker_steer",
    "worker_list",
    "worker_read",
    "wait_on",
];
/// How long an agent rests after a turn before a message starts another, so a
/// message the person queued in the app goes first.
pub(super) const SETTLE_MS: u64 = 1500;
/// Short backoff before retrying a mid-turn steer after a transient busy or turn-boundary race.
pub(super) const MID_TURN_RETRY_MS: u64 = 500;
/// How long an agent rests after a turn before messages nobody waits on, such as a trigger's or a
/// teammate's report, start another, so those that come close together are read in one turn.
pub(super) const AUTO_SETTLE_MS: u64 = 30_000;
/// How long a calm report waiting on its worker to go idle waits at most before waking its lead anyway.
pub(super) const CALM_CEILING_MS: u64 = 10 * 60 * 1000;
/// How long after a worker's turn ends its report to its lead is taken to be on its way,
/// before the report has begun.
pub(super) const REPORT_DUE_MS: u64 = 10_000;
/// Fallback ceiling for holding a local worker open while its report waits on a linked host's lead.
pub(super) const REMOTE_UNREAD_MAX_MS: u64 = 10 * 60 * 1000;
/// How long Sikemux remembers that an agent reported, so the chief's digest does not repeat it.
pub(super) const REPORTED_MS: u64 = 24 * 60 * 60_000;
/// How long after waking an asleep chat failed before it is tried again.
pub(super) const WAKE_RETRY_MS: u64 = 60_000;
/// A terminal agent takes the Enter that sends a pasted message only once it
/// has taken in the paste.
pub(super) const ENTER_AFTER_PASTE: Duration = Duration::from_millis(150);
/// A terminal agent that keeps printing this long after the Enter that sends
/// a paste has started a turn on it.
pub(super) const TURN_OUTPUT_MS: u64 = 1000;
/// Pastes a terminal agent may leave untaken in a row before Sikemux stops
/// typing into it until it starts a turn of its own.
pub(super) const MAX_MISSED_PASTES: u8 = 3;

/// Hands a new agent its task: into a turn, or ahead of whatever waits for
/// it when it is already busy with something else.
pub(crate) async fn hand_task(
    core: &Arc<Core>,
    agent_id: &str,
    task: String,
) -> Result<(), String> {
    super::mail::taint_for_untrusted_envelope(core, agent_id, &task);
    let mailbox = &core.harness().mailbox;
    let from = core
        .names()
        .get(agent_id)
        .and_then(|named| named.parent)
        .unwrap_or_else(|| Sender::Auto.id().to_owned());
    let queued = Queued {
        text: task.clone(),
        origin: Some(Origin {
            from,
            kind: MessageKind::Message,
            awaited: false,
            prompt_wake: false,
            calm: None,
            group: None,
        }),
        mark: None,
        paths: Vec::new(),
        coalesce: None,
        delayed_since: None,
        coalesced: 0,
        after_turn: false,
    };
    if mailbox.has_waiting(agent_id) {
        log(core, agent_id, [&queued], MessageOutcome::Waiting);
        mailbox.put_back(agent_id, vec![queued]);
        return Ok(());
    }
    match chat::letter(core, agent_id, task, Vec::new(), false).await {
        Ok(delivered @ (Delivery::Steered | Delivery::NewTurn)) => {
            let outcome = match delivered {
                Delivery::Steered => MessageOutcome::Steered,
                _ => MessageOutcome::NewTurn,
            };
            log(core, agent_id, [&queued], outcome);
            Ok(())
        }
        Ok(Delivery::TurnEnded | Delivery::Busy | Delivery::Refused) => {
            log(core, agent_id, [&queued], MessageOutcome::Waiting);
            mailbox.put_back(agent_id, vec![queued]);
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Delivers a pre-wrapped `<external-agent-message>` frame to a local agent without adding an
/// inner `<agent-message>` wrapper. External messages can never satisfy permission prompts.
pub(crate) async fn deliver_external_a2a(
    core: &Arc<Core>,
    target: &Listed,
    wrapped_xml: String,
) -> Result<Value, String> {
    let mut letter = Letter::from_sender(
        Sender::Hosts,
        MessageKind::Message,
        wrapped_xml.clone(),
        None,
    );
    letter.waits = true;
    deliver_as(core, target, letter, wrapped_xml).await
}

/// The latest messages between agents in `project`, newest first.
pub(crate) fn logged(core: &Core, project: &str, limit: Option<usize>) -> Vec<MessageEntry> {
    let limit = limit.unwrap_or(log::MAX_READ).min(log::MAX_READ);
    core.harness().mailbox.log.read(project, limit)
}

/// Notes in the log of the project of agent `to` what became of messages
/// for it.
fn log<'a>(
    core: &Core,
    to: &str,
    queued: impl IntoIterator<Item = &'a Queued>,
    outcome: MessageOutcome,
) {
    let queued: Vec<&Queued> = queued.into_iter().collect();
    let answers = queued.iter().any(|queued| {
        queued
            .origin
            .as_ref()
            .is_some_and(|origin| origin.kind == MessageKind::Answer)
    });
    if answers && !matches!(outcome, MessageOutcome::Waiting | MessageOutcome::Returned) {
        core.harness().questions.delivered(to);
    }
    let Some(project) = core.names().get(to).map(|named| named.project) else {
        return;
    };
    let at = epoch_ms();
    let to_name = core.names().name(to);
    let mut logged = false;
    for queued in queued {
        let from = queued.origin.as_ref().map(|origin| origin.from.clone());
        core.harness().mailbox.log.append(
            &project,
            at,
            &MessageEntry {
                at,
                from_name: from.as_deref().and_then(|from| core.names().name(from)),
                from,
                kind: queued.origin.as_ref().map(|origin| origin.kind),
                to: to.to_owned(),
                to_name: to_name.clone(),
                outcome,
            },
        );
        logged = true;
    }
    if logged {
        core.changed(What::View);
    }
}

fn message_text(_core: &Core, params: &Value) -> Result<String, String> {
    match params.get("text") {
        Some(Value::String(text)) if !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES => {
            Ok(text.clone())
        }
        Some(Value::String(text)) if !text.trim().is_empty() => Err(format!(
            "text is {} bytes; a message holds at most {MAX_TEXT_BYTES}, so put long material in a file and send its path",
            text.len(),
        )),
        _ => Err("text must be the message, as nonempty text".into()),
    }
}

/// An agent's name and the host it is said to run on, as in "Otter on
/// studio" or "Otter@studio".
pub(super) fn on_host(wanted: &str) -> (&str, Option<&str>) {
    if let Some((name, host)) = wanted.split_once('@') {
        return (name.trim(), Some(host.trim()));
    }
    let lower = wanted.to_ascii_lowercase();
    let split = lower
        .find(" on ")
        .and_then(|at| Some((wanted.get(..at)?, wanted.get(at + 4..)?)));
    match split {
        Some((name, host)) => (name.trim(), Some(host.trim())),
        None => (wanted, None),
    }
}

/// What `agent_send` takes as `to` for every other agent of the caller's team.
const TEAM: &str = "team";
const MAX_TO_BYTES: usize = 2000;
const MAX_SWITCH_BYTES: usize = 200;

pub(crate) struct SendOutcome {
    pub(crate) response: Value,
    pub(crate) reached_agents: Vec<String>,
}

/// Sends one message to every other agent of `from`'s team: the agent that
/// leads it and every agent it started, each delivered as a message of its own.
async fn send_team(
    core: &Arc<Core>,
    request: &HarnessRequest,
    from: &str,
) -> Result<SendOutcome, String> {
    let top = core.names().team_of(from);
    let members: Vec<String> = core
        .names()
        .team(&top)
        .into_iter()
        .filter(|member| member != from)
        .collect();
    if members.is_empty() {
        return Err("You have no team: no agent leads you and you started none".into());
    }
    let named = members
        .into_iter()
        .map(|member| (at_name_now(core, &member), member))
        .collect();
    Ok(send_each(core, request, named).await)
}

/// Sends one message to each of `to`, its shown name and its address, all at once, each
/// delivered as a message of its own, and answers with each one's delivery in order.
async fn send_each(
    core: &Arc<Core>,
    request: &HarnessRequest,
    to: Vec<(String, String)>,
) -> SendOutcome {
    let sending = to.into_iter().map(|(name, address)| {
        let mut one = request.clone();
        if let Some(params) = one.params.as_object_mut() {
            params.insert("to".into(), Value::String(address));
        }
        async move { (name, Box::pin(send_with_reached(core, &one)).await) }
    });
    let answers = futures_util::future::join_all(sending).await;
    let (mut sent, mut failed, mut reached_agents) = (Vec::new(), Vec::new(), Vec::new());
    for (name, answer) in answers {
        let shown = at_name(&name);
        match answer {
            Ok(outcome) => {
                for agent_id in outcome.reached_agents {
                    if !reached_agents.contains(&agent_id) {
                        reached_agents.push(agent_id);
                    }
                }
                sent.push(json!({
                    "to": shown,
                    "id": outcome.response.get("id"),
                    "thread": outcome.response.get("thread"),
                    "delivery": outcome.response.get("delivery"),
                    "next": outcome.response.get("next"),
                }));
            }
            Err(why) => failed.push(json!({ "to": shown, "error": why })),
        }
    }
    SendOutcome {
        response: json!({ "sent": sent, "failed": failed }),
        reached_agents,
    }
}

pub(crate) async fn send(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    send_with_reached(core, request)
        .await
        .map(|out| out.response)
}

pub(crate) async fn send_with_reached(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<SendOutcome, String> {
    let from = request
        .agent_id
        .clone()
        .ok_or("message needs the calling agent's id")?;
    let work_ref = super::delivery_contract::parse_work_id(&request.params)?;
    let requested_thread = super::caller::text_param(&request.params, "thread", 128)?
        .or(super::caller::text_param(&request.params, "threadId", 128)?)
        .map(str::to_owned);
    let to = match request.params.get("to") {
        Some(Value::String(to)) if !to.trim().is_empty() && to.len() <= MAX_TO_BYTES => {
            Some(to.clone())
        }
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        _ => {
            return Err("to must be the agent's name or id, or several separated by commas".into());
        }
    };
    let text = message_text(core, &request.params)?;
    let Some(to) = to else {
        let Some(work) = work_ref else {
            return Err("Pass either `to` (agent or teammate) or `work_id` (work thread)".into());
        };
        let work_id_str = work.canonical();
        let thread = requested_thread.unwrap_or_else(|| work_id_str.clone());
        match work {
            super::delivery_contract::WorkIdRef::Board(id) => {
                let board_id =
                    u64::try_from(id).map_err(|_| format!("invalid work_id '{work_id_str}'"))?;
                let project = super::caller::project_of(core, request);
                let sender_label = at_name_now(core, &from);
                let notified_owner = super::board::append_card_message(
                    core,
                    &project,
                    board_id,
                    &from,
                    &sender_label,
                    &text,
                )?;
                return Ok(SendOutcome {
                    response: super::delivery_contract::DeliveryReceipt::saved_and_notified(
                        work_id_str,
                        thread,
                    )
                    .into_value(),
                    reached_agents: notified_owner.into_iter().collect(),
                });
            }
            super::delivery_contract::WorkIdRef::Ledger(ledger_id) => {
                let response = super::work_ledger::append_ledger_work_event(
                    core, request, &ledger_id, &text, None,
                )
                .await?;
                return Ok(SendOutcome {
                    response,
                    reached_agents: Vec::new(),
                });
            }
        }
    };
    let why = super::caller::text_param(&request.params, "why", MAX_WHY_BYTES)?.map(str::to_owned);
    let answers = match request.params.get("answers") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(Answering {
            id: id.trim().to_owned(),
            why,
        }),
        Some(_) => return Err("answers must be the id of the question this answers".into()),
    };
    let run_on = super::caller::text_param(&request.params, "runOn", MAX_SWITCH_BYTES)?;
    let updating_ask = super::caller::text_param(&request.params, "ask", 128)?.map(str::to_owned);
    let switching = run_on.is_some();
    if switching && (to.contains(',') || to.trim().eq_ignore_ascii_case(TEAM)) {
        return Err("runOn switches one agent at a time".into());
    }
    if to.trim().eq_ignore_ascii_case(TEAM) {
        if answers.is_some() {
            return Err("answers goes to one agent, not the team".into());
        }
        if updating_ask.is_some() {
            return Err("ask goes to one agent, not the team".into());
        }
        return Box::pin(send_team(core, request, &from)).await;
    }
    if to.contains(',') {
        let mut several: Vec<String> = Vec::new();
        for name in to.split(',').map(str::trim).filter(|name| !name.is_empty()) {
            if !several.iter().any(|seen| seen.eq_ignore_ascii_case(name)) {
                several.push(name.to_owned());
            }
        }
        if answers.is_some() {
            return Err("answers goes to one agent, not several".into());
        }
        if updating_ask.is_some() {
            return Err("ask goes to one agent, not several".into());
        }
        if several.iter().any(|name| name.eq_ignore_ascii_case(TEAM)) {
            return Err("team goes alone in to, not among other names".into());
        }
        let named = several
            .into_iter()
            .map(|name| (name.clone(), name))
            .collect();
        return Ok(send_each(core, request, named).await);
    }
    let updating_ask = match updating_ask {
        Some(ask) => Some(super::questions::check_open_ask_for_update(core, &ask)?),
        None => None,
    };
    if let Some(result) = try_send_peer_a2a(
        core,
        request,
        &from,
        &to,
        text.clone(),
        answers.as_ref(),
        switching,
    )
    .await
    {
        return result.map(|response| SendOutcome {
            response,
            reached_agents: Vec::new(),
        });
    }
    if core.space().taint().external_chat(&from).is_some() || from.starts_with("a2a-") {
        return Err(
            "Blocked by external A2A ChatTaint sandbox: isolated A2A sessions may only send outbound peer A2A replies (`<teammate>#@<agent>`)."
                .into(),
        );
    }
    let caller_project = super::caller::project_of(core, request);
    super::hosts::peers::find(core, &from, &caller_project, &to, true).await;
    let found = {
        let (core, request, answers) = (core.clone(), request.clone(), answers.clone());
        blocking(move || {
            let project = super::caller::project_of(&core, &request);
            let agents = listed(&core);
            let (target, access_grant) = match resolve_for_with_grant(
                &core,
                &agents,
                &to,
                &project,
                &from,
                AccessMode::Send { explicit_id: false },
            ) {
                Ok(found) => found,
                Err(why) => {
                    if let Some(slug) = super::roster::parse_chief_alias(&to) {
                        if let Ok(target_project) = super::roster::resolve_chief_project(
                            &core,
                            slug,
                            &project,
                            &from,
                            AccessMode::Send { explicit_id: false },
                        ) {
                            if target_project.chief.is_none() {
                                return Ok(Found::UnseatedChief(Box::new(target_project)));
                            }
                        }
                        return Err(why.into());
                    }
                    let (wanted, on) = on_host(to.trim().trim_start_matches('@'));
                    if on.is_some() {
                        return Err(why.into());
                    }
                    let named = |agent: &Listed| {
                        agent.agent_id == wanted
                            || (agent.name.as_deref())
                                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
                                && super::roster::reaches(&core, agent, &project, &from)
                    };
                    if agents.iter().any(named) {
                        return Err(why.into());
                    }
                    if let Some((_, ran)) = core.names().closed_worker(&from, wanted) {
                        return Ok(Found::Closed(wanted.to_owned(), ran));
                    }
                    return match super::hosts::reopen::closed_elsewhere(&core, &from, wanted) {
                        Some(worker) => Ok(Found::ClosedElsewhere(worker.name)),
                        None => Err(why.into()),
                    };
                }
            };
            if target.agent_id == from {
                return Err("That agent is you".into());
            }
            let mut letter =
                letter_from(&core, &agents, MessageKind::Message, from.clone(), text, None);
            if let Some(Answering { id, .. }) =
                answers.as_ref().filter(|_| target.reach != Reach::Remote)
            {
                let name = target.name.as_deref().unwrap_or(&target.agent_id);
                let asked = core
                    .harness()
                    .questions
                    .asked_of(&letter.from_id, &target.agent_id, id)
                    .ok_or_else(|| {
                        core.harness()
                            .questions
                            .not_asked(&letter.from_id, name, id)
                    })?;
                letter.kind = MessageKind::Answer;
                letter.note = Some(lead_answer_note(&letter.from_name, &asked));
            } else if letter.kind == MessageKind::Message
                && Sender::of(&letter.from_id).is_none()
                && access_grant == SpaceAccessGrant::OneWayPersonalRuleReport
            {
                let from_proj = Path::new(&project)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&project);
                let sender = called(&letter.from_name, &letter.from_id);
                let origin = if from_proj.is_empty() {
                    sender
                } else {
                    format!("{sender} ({from_proj})")
                };
                letter.note = Some(format!(
                    "One-way cross-Space report from {origin} authorized by a personal rule, not by the person. Replies back across isolated Spaces are blocked by the Home/Work boundary guard; handle locally or ask the person instead of replying."
                ));
            } else if letter.kind == MessageKind::Message
                && Sender::of(&letter.from_id).is_none()
                && !project.is_empty()
                && !target.project.is_empty()
                && target.project != project
                && !super::roster::same_team(&core, &letter.from_id, &target.agent_id)
            {
                let target_shown = target
                    .name
                    .as_deref()
                    .map(at_name)
                    .unwrap_or_else(|| target.agent_id.clone());
                let hop = core
                    .harness()
                    .mailbox
                    .next_consult_hop(&letter.from_id, &target_shown, letter.at)
                    .map_err(crate::server::CoreError::from)?;
                letter.consult_hop = Some(hop);
                let from_proj = Path::new(&project)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&project);
                let sender = called(&letter.from_name, &letter.from_id);
                let framing = if hop >= MAX_CONSULT_HOPS {
                    format!(
                        "Cross-project consult reply (hop {hop}/{MAX_CONSULT_HOPS}, terminal) from {sender} ({from_proj}), not by the person. Do not reply back; proceed with your own work or ask the person."
                    )
                } else {
                    format!(
                        "Cross-project consult (hop {hop}/{MAX_CONSULT_HOPS}) from {sender} ({from_proj}), not by the person. Answer concisely if needed; do not ping back for pleasantries or chain to other project chiefs."
                    )
                };
                letter.note = Some(framing);
            }
            Ok(Found::Open(target, Box::new(letter)))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let (target, letter) = match found {
        Found::Open(target, letter) => (target, *letter),
        Found::Closed(name, _) | Found::ClosedElsewhere(name) if switching => {
            return Err(format!(
                "{} had closed; reopen it with {} and the cli/model it should run on",
                at_name(&name),
                sikemux_base::cli::tool_hints::WORKER_SPAWN,
            ));
        }
        Found::Closed(name, ran) if calls_off(&message_text(core, &request.params)?) => {
            if updating_ask.is_some() {
                return Err(format!(
                    "{} had closed and this message calls it off, so it will not update the ask",
                    at_name(&name)
                ));
            }
            return Ok(SendOutcome {
                response: called_off(&name, &format!("{}, cli {}", ran.session_id, ran.provider)),
                reached_agents: Vec::new(),
            });
        }
        Found::ClosedElsewhere(name) if calls_off(&message_text(core, &request.params)?) => {
            if updating_ask.is_some() {
                return Err(format!(
                    "{} had closed and this message calls it off, so it will not update the ask",
                    at_name(&name)
                ));
            }
            return Ok(SendOutcome {
                response: called_off(&name, &name),
                reached_agents: Vec::new(),
            });
        }
        Found::Closed(name, ran) => {
            let (opened, agent_id, shown_name) = reopen(core, request, &name, ran).await?;
            if let Some(ask_id) = updating_ask {
                mark_updating_for_reopened(core, &ask_id, &agent_id, shown_name.as_deref());
            }
            return Ok(SendOutcome {
                response: opened,
                reached_agents: vec![agent_id],
            });
        }
        Found::ClosedElsewhere(name) => {
            let (opened, agent_id, shown_name) = reopen_elsewhere(core, request, &name).await?;
            if let Some(ask_id) = updating_ask {
                mark_updating_for_reopened(core, &ask_id, &agent_id, shown_name.as_deref());
            }
            return Ok(SendOutcome {
                response: opened,
                reached_agents: vec![agent_id],
            });
        }
        Found::UnseatedChief(target_project) => {
            let chief_id = super::chief::seat_project(core, &target_project)
                .await
                .map_err(|why| {
                    format!(
                        "chief:{} ({}) could not be seated: {why}",
                        super::project_cards::slug_of(&target_project.name),
                        target_project.name
                    )
                })?;
            let mut retry = request.clone();
            if let Some(params) = retry.params.as_object_mut() {
                params.insert("to".into(), Value::String(chief_id));
            }
            return Box::pin(send_with_reached(core, &retry)).await;
        }
    };
    let from = letter.from_id.clone();
    if answers.is_none() && run_on.is_none() && updating_ask.is_none() {
        if let Some(auto) =
            super::teammate_asks::intercept_worker_status_ping(core, &from, &target, &letter.text)
        {
            return Ok(SendOutcome {
                response: auto,
                reached_agents: Vec::new(),
            });
        }
    }
    if target.reach == Reach::Remote {
        let sent = carry(
            core,
            &caller_project,
            &target,
            letter,
            answers,
            run_on.map(str::to_owned),
        )
        .await?;
        if let Some(ask_id) = updating_ask {
            mark_updating_for_target(core, &ask_id, &target);
        }
        let reached_agents = if is_delivered_receipt(&sent) {
            vec![target.agent_id.clone()]
        } else {
            Vec::new()
        };
        return Ok(SendOutcome {
            response: sent,
            reached_agents,
        });
    }
    let mut target = target;
    let _switched = match run_on {
        Some(run_on) => {
            let shown = target
                .name
                .as_deref()
                .map(at_name)
                .unwrap_or_else(|| target.agent_id.clone());
            let switched = super::chat::switch::switch(core, &target.agent_id, run_on)
                .await
                .map_err(|why| format!("{shown} was not switched or sent this: {why}"))?;
            if core.chats().get(&target.agent_id).is_some() {
                target.reach = Reach::Chat;
            }
            Some(switched)
        }
        None => None,
    };
    let answer = letter.text.clone();
    let raw_sent = deliver(core, &target, letter).await?;
    let raw_delivery = raw_sent
        .get("delivery")
        .and_then(Value::as_str)
        .unwrap_or("saved_and_notified");
    core.seen().called(&target.agent_id);
    core.changed(What::Agents);
    if let Some(answering) = answers {
        settle_answer(core, from, target.agent_id.clone(), answering, answer).await;
    }
    if let Some(ask_id) = updating_ask {
        mark_updating_for_target(core, &ask_id, &target);
    }
    let receipt_id = work_ref
        .as_ref()
        .map(super::delivery_contract::WorkIdRef::canonical)
        .unwrap_or_else(|| target.agent_id.clone());
    let receipt_thread = requested_thread.unwrap_or_else(|| receipt_id.clone());
    let response =
        super::delivery_contract::local_message_receipt(receipt_id, receipt_thread, raw_delivery)
            .into_value();
    let reached_agents = if is_delivered_receipt(&response) {
        vec![target.agent_id.clone()]
    } else {
        Vec::new()
    };
    Ok(SendOutcome {
        response,
        reached_agents,
    })
}

fn is_delivered_receipt(response: &Value) -> bool {
    !matches!(
        response.get("delivery").and_then(Value::as_str),
        Some(
            "repeat"
                | "already_delivered"
                | "held"
                | "dropped"
                | "autoAnswered"
                | "auto_answered"
                | "notSent"
                | "not_sent"
        )
    )
}

fn mark_updating_for_target(core: &Core, ask_id: &str, target: &Listed) {
    let mut updater = super::questions::asker_for_agent(core, &target.agent_id);
    if let Some(name) = target.name.as_deref().filter(|name| !name.is_empty()) {
        updater.name = name.to_owned();
    }
    if !target.cli.trim().is_empty() {
        updater.cli = target.cli.clone();
    }
    let _ = super::questions::mark_updating(core, ask_id, updater);
}

fn mark_updating_for_reopened(core: &Core, ask_id: &str, agent_id: &str, shown_name: Option<&str>) {
    if agent_id.trim().is_empty() {
        return;
    }
    let mut updater = super::questions::asker_for_agent(core, agent_id);
    if let Some(name) = shown_name
        .map(|name| name.trim().trim_start_matches('@'))
        .filter(|name| !name.is_empty())
    {
        updater.name = name.to_owned();
    }
    let _ = super::questions::mark_updating(core, ask_id, updater);
}

fn peer_first_word(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

pub(crate) struct ResolvedPeerA2A {
    pub(crate) target: super::work_ledger::A2ATarget,
    scope_id: String,
    bound_folder: String,
    project_binding: sikemux_accounts::peer::ProjectBinding,
    pub(crate) to_agent: String,
    peer_label: String,
}

/// Parses a same-org A2A handle of the form `<person>#@<agent>` or `<person>#<agent>`
/// (e.g. `Vikas#Chief`, `Vikas#@Chief`, `Vikas#@Shizuru`). Rejects numeric task refs like `foo#123`.
fn parse_peer_a2a_handle(trimmed: &str) -> Option<(&str, String)> {
    let (person_raw, rest) = trimmed.split_once('#')?;
    let person_part = person_raw.trim().trim_start_matches('@').trim();
    if person_part.is_empty() || person_part.contains('/') {
        return None;
    }
    let rest = rest.trim();
    if let Some(after_at) = rest.strip_prefix('@') {
        let agent = after_at.trim();
        let to_agent = if agent.is_empty() {
            "Chief".to_owned()
        } else {
            agent.to_owned()
        };
        return Some((person_part, to_agent));
    }
    if rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((person_part, rest.to_owned()))
}

pub(crate) fn resolve_peer_a2a_target(
    core: &Core,
    project: &str,
    _from: &str,
    to: &str,
) -> Option<Result<ResolvedPeerA2A, String>> {
    let trimmed = to.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Same-org A2A handle: `<person>#<agent>` or `<person>#@<agent>`.
    let (person_part, to_agent) = parse_peer_a2a_handle(trimmed)?;
    let teammates = super::peer::teammates_of(core, project);
    let matched: Vec<_> = teammates
        .iter()
        .filter(|tm| {
            tm.person.member.eq_ignore_ascii_case(person_part)
                || tm.ask_target.eq_ignore_ascii_case(person_part)
                || tm.person.name.eq_ignore_ascii_case(person_part)
                || peer_first_word(&tm.person.name).eq_ignore_ascii_case(person_part)
        })
        .collect();
    if matched.is_empty() {
        return None;
    }
    if matched.len() > 1 {
        let choices: Vec<String> = matched
            .iter()
            .map(|tm| format!("{} (\"{}#@Chief\")", tm.person.name, tm.ask_target))
            .collect();
        return Some(Err(format!(
            "More than one teammate matches `{person_part}`: {}",
            choices.join(", ")
        )));
    }
    let &tm = matched.first()?;
    if super::shares::paused(core, project) {
        return Some(Err("sharing is paused for this project".into()));
    }
    if super::teammate_asks::is_project_paused(core, project) {
        return Some(Err(
            "teammate coordination is paused for this project".into()
        ));
    }

    let local_project = core.workspaces().projects().into_iter().find(|known| {
        known.path.to_string_lossy().trim_end_matches('/') == project.trim_end_matches('/')
    });
    let (project_binding, local_project_id) =
        if let Some(link) = local_project.as_ref().and_then(|p| p.org_project.as_ref()) {
            if !super::peer_a2a::orgs_match(core, &link.org_id, &tm.org_id) {
                return Some(Err(
                    "project belongs to a different organization than the selected teammate".into(),
                ));
            }
            if !link.is_active() {
                return Some(Err(
                    "this org project is archived or your access was revoked".into(),
                ));
            }
            (
                sikemux_accounts::peer::ProjectBinding::ProjectUid(link.org_project_id.clone()),
                Some(link.org_project_id.clone()),
            )
        } else if let Some(space_org) = super::shares::space_home_org(core, project) {
            if !super::peer_a2a::orgs_match(core, &space_org, &tm.org_id) {
                return Some(Err(
                    "space belongs to a different organization than the selected teammate".into(),
                ));
            }
            (
                sikemux_accounts::peer::ProjectBinding::ProjectUid(
                    super::shares::org_space_key_str(&tm.org_id),
                ),
                None,
            )
        } else {
            let shared_matches = super::shares::shared_with(core, project)
                .as_deref()
                .is_some_and(|shared| super::peer_a2a::orgs_match(core, shared, &tm.org_id));
            if !shared_matches {
                return Some(Err(
                    "project is not shared with the selected teammate's organization".into(),
                ));
            }
            let binding = tm
                .shared_keys
                .first()
                .cloned()
                .or_else(|| {
                    super::shares::share_keys(core, Path::new(project))
                        .into_iter()
                        .next()
                })
                .map(sikemux_accounts::peer::ProjectBinding::RepoHash)
                .unwrap_or_else(|| {
                    sikemux_accounts::peer::ProjectBinding::ProjectUid(
                        super::shares::org_space_key_str(&tm.org_id),
                    )
                });
            (binding, None)
        };

    let hosts = super::peer::hosts_for_member(core, &tm.org_id, &tm.person.member);
    let peer_label = format!("@{} ({})", to_agent, tm.person.name);
    Some(Ok(ResolvedPeerA2A {
        target: super::work_ledger::A2ATarget {
            org: tm.org_id.clone(),
            local_project_id,
            member: tm.person.member.clone(),
            hosts,
            server_id: None,
        },
        scope_id: tm.org_id.clone(),
        bound_folder: project.to_owned(),
        project_binding,
        to_agent,
        peer_label,
    }))
}

pub(crate) async fn try_send_peer_a2a(
    core: &Arc<Core>,
    request: &HarnessRequest,
    from: &str,
    to: &str,
    text: String,
    answers: Option<&Answering>,
    switching: bool,
) -> Option<Result<Value, String>> {
    let project = super::caller::project_of(core, request);
    let resolved = match resolve_peer_a2a_target(core, &project, from, to)? {
        Ok(resolved) => resolved,
        Err(err) => return Some(Err(err)),
    };
    if answers.is_some() {
        return Some(Err(
            "answers is only supported for local or linked-host agents, not peer A2A messages"
                .into(),
        ));
    }
    if switching {
        return Some(Err("runOn cannot be used with peer A2A targets".into()));
    }
    if request
        .params
        .get("ask")
        .and_then(Value::as_str)
        .is_some_and(|ask| !ask.trim().is_empty())
    {
        return Some(Err(
            "ask is only supported for local or linked-host agents, not peer A2A messages".into(),
        ));
    }
    let org_policy = super::exec_policy::resolve_org_policy(core, &resolved.scope_id);
    if org_policy
        .as_ref()
        .is_some_and(|p| !p.effective_a2a_enabled())
    {
        return Some(Err(
            "Organization policy disables agent-to-agent coordination for this org.".into(),
        ));
    }
    if let Err(err) = core.peer().ledger.check_agent_rate_limit(from) {
        return Some(Err(err));
    }
    let requested_thread_id = match super::caller::text_param(&request.params, "thread", 128)
        .and_then(|v| match v {
            Some(found) => Ok(Some(found)),
            None => super::caller::text_param(&request.params, "threadId", 128),
        }) {
        Ok(id) => id.map(str::to_owned),
        Err(err) => return Some(Err(err)),
    };
    let mut ctx = match super::peer_a2a::prepare_outbound_thread(
        core,
        from,
        &resolved.scope_id,
        &resolved.target.member,
        requested_thread_id.as_deref(),
    ) {
        Ok(ctx) => ctx,
        Err(err) => return Some(Err(err)),
    };
    if let Some(policy) = org_policy.as_ref() {
        ctx.max_hops = policy.effective_a2a_max_hops(ctx.max_hops);
        ctx.max_turns = policy.effective_a2a_max_turns(ctx.max_turns);
        if ctx.hop > ctx.max_hops {
            return Some(Err(format!(
                "Organization policy caps A2A hops at {} (attempted hop {}).",
                ctx.max_hops, ctx.hop
            )));
        }
        if ctx.turn > ctx.max_turns {
            return Some(Err(format!(
                "Organization policy caps A2A turns at {} (attempted turn {}).",
                ctx.max_turns, ctx.turn
            )));
        }
    }
    let from_agent_name = core.names().name(from);
    let from_agent = from_agent_name
        .as_deref()
        .map(|name| name.trim_start_matches('@').to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Chief".to_owned());
    let from_agent_cli = core.workspaces().agent(from).map(|agent| agent.provider);
    let from_org_slug = super::shares::org_name(core, &resolved.target.org)
        .map(|name| super::peer_a2a::org_slug(&name));
    let project_name = Path::new(&resolved.bound_folder)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned);
    let message = sikemux_accounts::peer::PeerAgentMessage {
        message_id: format!("a2a-msg-{}", uuid::Uuid::now_v7()),
        thread_id: ctx.thread_id.clone(),
        kind: sikemux_accounts::peer::PeerAgentMessageKind::Chat,
        from_org: resolved.target.org.clone(),
        from_org_slug,
        from_member: String::new(),
        from_member_name: String::new(),
        from_agent,
        from_agent_cli,
        to_agent: Some(resolved.to_agent.clone()),
        project: resolved.project_binding.clone(),
        project_name,
        body: text,
        work: None,
        reply_to: None,
        hop: ctx.hop,
        max_hops: Some(ctx.max_hops),
        turn: ctx.turn,
        max_turns: Some(ctx.max_turns),
        created_at_ms: epoch_ms(),
    };
    let res = match super::work_ledger::send_a2a_message(
        core,
        &resolved.target,
        message.clone(),
        Some(Path::new(&resolved.bound_folder)),
        Some(from),
    )
    .await
    {
        Ok(res) => res,
        Err(err) => return Some(Err(err)),
    };
    let outcome = MessageOutcome::Delivered;
    super::peer_a2a::record_outbound_sent(
        core,
        &resolved.bound_folder,
        &resolved.scope_id,
        &resolved.target.org,
        &resolved.target.member,
        &resolved.peer_label,
        &message,
        from,
        from_agent_name,
        outcome,
    );
    let receipt_id = if res.work_id.is_empty() {
        message.message_id.clone()
    } else {
        res.work_id.clone()
    };
    let out =
        super::delivery_contract::DeliveryReceipt::saved_and_notified(receipt_id, ctx.thread_id)
            .into_value();
    Some(Ok(out))
}

enum Found {
    Open(Listed, Box<Letter>),
    /// A closed agent the sender led, by the name it was sent to.
    Closed(String, super::names::RanSession),
    /// A worker of the sender's that closed on a linked host, by its name.
    ClosedElsewhere(String),
    /// A sibling project targeted via `chief:<project>` whose `@Chief` has not been seated yet.
    UnseatedChief(Box<sikemux_view::workspace::ProjectInfo>),
}

/// Reopens on its host a worker of the sender's that closed on a linked host, with the message
/// as its task.
async fn reopen_elsewhere(
    core: &Arc<Core>,
    request: &HarnessRequest,
    name: &str,
) -> Result<(Value, String, Option<String>), String> {
    let shown = at_name(name);
    let text = message_text(core, &request.params)?;
    let opened = super::hosts::reopen::reopen(core, request, None, name, text)
        .await
        .map_err(|why| format!("{shown} had closed, and reopening it failed: {why}"))?;
    let shown_open = opened
        .get("name")
        .and_then(Value::as_str)
        .map(at_name)
        .unwrap_or_else(|| shown.clone());
    let agent_id = opened
        .get("agentId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| shown_open.clone());
    let receipt = super::delivery_contract::DeliveryReceipt::new(
        agent_id.clone(),
        shown_open.clone(),
        super::delivery_contract::DELIVERY_REOPENED,
        super::delivery_contract::NEXT_WAIT_FOR_UPDATE,
    )
    .into_value();
    Ok((receipt, agent_id, Some(shown_open)))
}

/// Takes up again the session of a closed agent the sender led, with the message as its task.
/// The answer to a message that calls off the work of `name`, a worker that had closed, which
/// agent_spawn reopens with `resume`.
fn called_off(name: &str, resume: &str) -> Value {
    let shown = at_name(name);
    super::delivery_contract::DeliveryReceipt::new(
        shown.clone(),
        shown,
        super::delivery_contract::DELIVERY_NOT_SENT,
        format!(
            "already_closed (do_not_retry; reopen with {})",
            sikemux_base::cli::tool_hints::worker_spawn_resume(resume)
        ),
    )
    .into_value()
}

/// Whether `text` only calls work off, as a short message that opens with stop or cancel does.
fn calls_off(text: &str) -> bool {
    const OPENINGS: [&str; 12] = [
        "stop",
        "cancel",
        "abort",
        "halt",
        "drop it",
        "never mind",
        "nevermind",
        "stand down",
        "no need",
        "hold off",
        "scrap",
        "forget it",
    ];
    let text = text.trim().trim_start_matches('@').to_lowercase();
    let opens = |text: &str| {
        OPENINGS.iter().any(|opening| {
            text.strip_prefix(opening).is_some_and(|rest| {
                rest.chars()
                    .next()
                    .is_none_or(|next| !next.is_alphanumeric())
            })
        })
    };
    let after_name = (text.split_once(char::is_whitespace))
        .filter(|(first, _)| first.ends_with([',', ':']))
        .map(|(_, rest)| rest.trim_start());
    text.chars().count() <= CALL_OFF_CHARS && (opens(&text) || after_name.is_some_and(opens))
}

/// The longest message read as only calling work off; a longer one gives the worker more to do.
const CALL_OFF_CHARS: usize = 280;

async fn reopen(
    core: &Arc<Core>,
    request: &HarnessRequest,
    name: &str,
    ran: super::names::RanSession,
) -> Result<(Value, String, Option<String>), String> {
    let shown = at_name(name);
    let agent_id =
        (core.names()).returning_id(Some(&ran.provider), &ran.session_id, core.open_agents());
    if core.workspaces().closed_agent(&agent_id).is_some() {
        let taken = super::launching::reopen_agent(core, agent_id)
            .await
            .map_err(|why| format!("{shown} had closed, and reopening it failed: {why}"))?;
        let mut message = request.clone();
        message.params =
            json!({ "to": taken.agent_id, "text": message_text(core, &request.params)? });
        Box::pin(send(core, &message)).await?;
        let receipt = super::delivery_contract::DeliveryReceipt::new(
            taken.agent_id.clone(),
            shown.clone(),
            super::delivery_contract::DELIVERY_REOPENED,
            super::delivery_contract::NEXT_WAIT_FOR_UPDATE,
        )
        .into_value();
        return Ok((receipt, taken.agent_id, Some(shown)));
    }
    let mut spawning = request.clone();
    spawning.params = json!({
        "prompt": message_text(core, &request.params)?,
        "resume": ran.session_id,
        "cli": ran.provider,
    });
    let opened = Box::pin(super::spawn::spawn(core, &spawning))
        .await
        .map_err(|why| format!("{shown} had closed, and reopening its session failed: {why}"))?;
    let now = opened
        .get("name")
        .and_then(Value::as_str)
        .map(at_name)
        .unwrap_or_else(|| shown.clone());
    let opened_id = opened
        .get("agentId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| now.clone());
    let receipt = super::delivery_contract::DeliveryReceipt::new(
        opened_id.clone(),
        now.clone(),
        super::delivery_contract::DELIVERY_REOPENED,
        super::delivery_contract::NEXT_WAIT_FOR_UPDATE,
    )
    .into_value();
    Ok((receipt, opened_id, Some(now)))
}

/// What the asker is told beside its lead's answer.
fn lead_answer_note(lead: &str, asked: &str) -> String {
    let lead = at_name(lead);
    format!(
        "Sent by {lead}, your lead in Sikemux, not by the person, answering the question you asked: {asked}\nIt does not approve actions that require the person directly, such as Vault secrets, gated tool approvals, or external publishes."
    )
}

/// Closes the question a lead answered and keeps the answer as a decision.
async fn settle_answer(
    core: &Arc<Core>,
    lead: String,
    asker: String,
    answering: Answering,
    answer: String,
) {
    let core = core.clone();
    let settled = blocking(move || {
        super::questions::lead_answered(
            &core,
            &lead,
            &asker,
            &answering.id,
            &answer,
            answering.why,
        );
        Ok(())
    })
    .await;
    if let Err(error) = settled {
        eprintln!("sikemux core: a lead's answer was not kept as a decision: {error}");
    }
}

/// Sends a letter to its agent on a linked host, noting it here as sent so
/// two agents that keep messaging each other across hosts are held too.
async fn carry(
    core: &Arc<Core>,
    caller_project: &str,
    target: &Listed,
    letter: Letter,
    question: Option<Answering>,
    run_on: Option<String>,
) -> Result<Value, String> {
    core.harness().mailbox.note_sent(&letter, &target.agent_id);
    let queued = Queued {
        text: String::new(),
        origin: Some(Origin {
            from: letter.from_id.clone(),
            kind: letter.kind,
            awaited: letter.awaited,
            prompt_wake: letter.prompt_wake,
            calm: letter.calm,
            group: letter.group.clone(),
        }),
        mark: None,
        paths: Vec::new(),
        coalesce: None,
        delayed_since: None,
        coalesced: 0,
        after_turn: false,
    };
    let from_boundary = Sender::of(&letter.from_id).is_none().then(|| {
        let sender_project = if !caller_project.is_empty() {
            caller_project.to_owned()
        } else {
            super::roster::project_of_agent(core, &letter.from_id)
        };
        super::roster::agent_boundary_snapshot(core, &letter.from_id, &sender_project)
    });
    let sent = super::hosts::route::deliver(
        core,
        &target.agent_id,
        letter.carried(&target.agent_id, question, run_on, from_boundary),
    )
    .await;
    let outcome = match &sent {
        Ok(answer) => match answer["delivery"].as_str() {
            Some("steered") => MessageOutcome::Steered,
            Some("newTurn") => MessageOutcome::NewTurn,
            Some("repeat") => MessageOutcome::Repeat,
            _ => MessageOutcome::Waiting,
        },
        Err(_) => MessageOutcome::Refused,
    };
    if letter.kind == MessageKind::Report && letter.calm.is_none() {
        let mailbox = &core.harness().mailbox;
        match outcome {
            MessageOutcome::Waiting => {
                let until = mailbox.note_remote_unread(&letter.from_id, &target.agent_id, false);
                core.finishing().wake.at(until);
            }
            MessageOutcome::Steered => {
                let until = mailbox.note_remote_unread(&letter.from_id, &target.agent_id, true);
                core.finishing().wake.at(until);
            }
            _ => {
                mailbox.clear_remote_unread(&letter.from_id);
            }
        }
    }
    if Sender::of(&letter.from_id).is_none()
        && letter.from_id != target.agent_id
        && !matches!(
            outcome,
            MessageOutcome::Refused | MessageOutcome::Repeat | MessageOutcome::Dropped
        )
    {
        super::swarm_safety::record_message_edge(
            core,
            letter.from_id.clone(),
            (!letter.from_name.is_empty()).then(|| letter.from_name.clone()),
            target.agent_id.clone(),
            target.name.clone(),
            letter.kind,
            &letter.text,
            letter.at,
            true,
        );
    }
    log(core, &target.agent_id, [&queued], outcome);
    sent
}

fn resting_target(core: &Core, agent_id: &str) -> Option<Listed> {
    let (launch, origin, feed) = core.chats().resting_snapshot(agent_id)?;
    let named = core.names().get(agent_id);
    let project = named
        .as_ref()
        .map(|named| named.project.clone())
        .unwrap_or_else(|| core.workspaces().project_of(&launch.cwd));
    let resumable = launch.resume_id.is_some();
    Some(Listed {
        agent_id: agent_id.to_owned(),
        name: named.as_ref().map(|named| named.name.clone()),
        project,
        cli: launch.provider,
        title: feed.title(),
        status: if resumable {
            sikemux_wire::protocol::AgentStatus::Asleep
        } else {
            sikemux_wire::protocol::AgentStatus::Stopped
        },
        parent: named.and_then(|named| named.parent).or(origin.started_by),
        active_at: core.seen().active_at(agent_id),
        rank: 0,
        reach: if resumable {
            Reach::Asleep
        } else {
            Reach::Stopped
        },
    })
}

/// A letter a linked host carried here for one of this host's agents, sent
/// by an agent on `host`, or the person's
/// answer to a question that went to a lead here first. `landed` names the
/// branch the sender's latest commits came back on, for its report to say.
pub(crate) async fn from_host(
    core: &Arc<Core>,
    host: Option<&str>,
    carried: Carried,
    landed: Option<(String, usize)>,
) -> Result<Value, String> {
    let to = carried.to.clone();
    let (mut target, host_grant) = {
        let core = core.clone();
        let from_id = carried.from_id.clone();
        let from_boundary = carried.from_boundary.clone();
        let kind = carried.kind;
        let has_answered = carried.answered.is_some();
        let question_id = carried.question.as_ref().map(|q| q.id.clone());
        blocking(move || {
            let target = listed(&core)
                .into_iter()
                .find(|agent| agent.agent_id == to && agent.reach != Reach::Remote)
                .or_else(|| resting_target(&core, &to))
                .ok_or_else(|| crate::server::CoreError::from("that agent is not on this host"))?;
            let verified_question = question_id.as_deref().is_some_and(|id| {
                core.harness()
                    .questions
                    .asked_of(&from_id, &target.agent_id, id)
                    .is_some()
            });
            let grant = if Sender::of(&from_id).is_none() && !verified_question {
                let mode = if kind == MessageKind::Message && !has_answered && question_id.is_none()
                {
                    AccessMode::Send { explicit_id: true }
                } else {
                    AccessMode::Send { explicit_id: false }
                };
                super::roster::check_remote_space_access(
                    &core,
                    &from_id,
                    from_boundary.as_ref(),
                    &target.project,
                    &target.agent_id,
                    mode,
                )
                .map_err(crate::server::CoreError::from)?
            } else {
                SpaceAccessGrant::Normal
            };
            Ok((target, grant))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let name = target
        .name
        .clone()
        .unwrap_or_else(|| target.agent_id.clone());
    let from_name = match host {
        Some(host) => format!("{} on {host}", carried.from_name),
        None => carried.from_name,
    };
    let note = if host_grant == SpaceAccessGrant::OneWayPersonalRuleReport {
        let sender = called(&from_name, &carried.from_id);
        Some(format!(
            "One-way cross-Space report from {sender} authorized by a personal rule, not by the person. Replies back across isolated Spaces are blocked by the Home/Work boundary guard; handle locally or ask the person instead of replying."
        ))
    } else {
        carried.note
    };
    let mut letter = Letter {
        kind: carried.kind,
        from_id: carried.from_id.clone(),
        from_name,
        cli: carried.cli,
        text: carried.text,
        at: epoch_ms(),
        note,
        answers: carried.answered,
        puts: None,
        paths: Vec::new(),
        waits: false,
        awaited: false,
        prompt_wake: false,
        calm: None,
        consult_hop: None,
        group: None,
        coalesce: None,
    };
    let landed_ref = landed.as_ref().map(|(branch, count)| {
        format!(
            "{branch} ({count} commit{})",
            if *count == 1 { "" } else { "s" }
        )
    });
    if let Some((branch, count)) = landed {
        letter.text.push_str(&format!(
            "\n\nIts commits came back to the branch {branch} in your checkout: {count} on top of the commit you started it from, the first holding your uncommitted changes as they were then. Merge what you want of them."
        ));
    }
    let sender_matches_lead = core.hosts().team.get(&letter.from_id).is_none_or(|worker| {
        worker
            .parent
            .as_deref()
            .is_none_or(|p| p == target.agent_id)
    });
    if letter.kind == MessageKind::Report
        && carried.question.is_none()
        && sender_matches_lead
        && group::is_in_active_group_for_lead(core, &target.agent_id, &letter.from_id)
        && !super::questions::asks_in(&letter.text)
    {
        if let Some(reason) = group::remote_report_failure_reason(&letter.text) {
            if group::fail_member_for_lead(
                core,
                &target.agent_id,
                &letter.from_id,
                reason,
                Some(letter.text.clone()),
            )
            .await
            {
                return Ok(json!({ "delivery": "grouped" }));
            }
        } else {
            let summary = group::clean_remote_report_summary(&letter.text);
            if group::complete_member_for_lead(
                core,
                &target.agent_id,
                &letter.from_id,
                summary,
                landed_ref,
            )
            .await
            {
                return Ok(json!({ "delivery": "grouped" }));
            }
        }
    }
    if let Some(Answering { id, .. }) = &carried.question {
        let asked = core
            .harness()
            .questions
            .asked_of(&letter.from_id, &target.agent_id, id)
            .ok_or_else(|| {
                core.harness()
                    .questions
                    .not_asked(&letter.from_id, &name, id)
            })?;
        letter.kind = MessageKind::Answer;
        letter.note = Some(lead_answer_note(&letter.from_name, &asked));
    }
    let switched = match carried.run_on.as_deref() {
        Some(run_on) => {
            let switched = super::chat::switch::switch(core, &target.agent_id, run_on)
                .await
                .map_err(|why| why.to_string())?;
            if core.chats().get(&target.agent_id).is_some() {
                target.reach = Reach::Chat;
            }
            Some(switched)
        }
        None => None,
    };
    let from = letter.from_id.clone();
    let answer = letter.text.clone();
    let mut sent = deliver(core, &target, letter).await?;
    if let (Some(switched), Some(fields)) = (switched, sent.as_object_mut()) {
        fields.insert("runsOn".into(), switched.into());
    }
    if let Some(answering) = carried.question {
        settle_answer(core, from, target.agent_id.clone(), answering, answer).await;
    }
    Ok(sent)
}

/// Tells an agent here something about a teammate on another host. Fails
/// when the agent has stopped or is gone.
pub(crate) async fn from_hosts(
    core: &Arc<Core>,
    to: String,
    text: String,
) -> Result<Value, String> {
    let target = {
        let core = core.clone();
        blocking(move || {
            listed(&core)
                .into_iter()
                .find(|agent| {
                    agent.agent_id == to && !matches!(agent.reach, Reach::Stopped | Reach::Remote)
                })
                .ok_or_else(|| "that agent is not running".into())
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let letter = Letter::from_sender(
        Sender::Hosts,
        MessageKind::Message,
        text,
        Some(HOSTS_NOTE.to_owned()),
    );
    deliver(core, &target, letter).await
}

/// Puts the question `id`, worded `text`, from one agent to its lead, with `note` in
/// place of the usual one. Fails when the lead has stopped or is gone.
pub(crate) async fn question(
    core: &Arc<Core>,
    id: String,
    from: String,
    to: String,
    text: String,
    note: String,
) -> Result<Value, String> {
    let (target, letter) = {
        let core = core.clone();
        blocking(move || {
            let agents = listed(&core);
            let target = agents
                .iter()
                .find(|agent| agent.agent_id == to && agent.reach != Reach::Stopped)
                .cloned()
                .ok_or("that agent is not running")?;
            let mut letter = letter_from(
                &core,
                &agents,
                MessageKind::Question,
                from,
                text,
                Some(note),
            );
            letter.puts = Some(id);
            Ok((target, letter))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    deliver(core, &target, letter).await
}

/// Hands an agent the person's answer to the question it asked.
pub(crate) async fn answer(
    core: &Arc<Core>,
    to: String,
    answers: Vec<(Answered, String, String, Vec<String>)>,
) -> Result<Value, String> {
    let target = {
        let core = core.clone();
        let to = to.clone();
        blocking(move || {
            listed(&core)
                .into_iter()
                .find(|agent| agent.agent_id == to)
                .ok_or_else(|| "that agent is gone".into())
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let chat = core.chats().get(&target.agent_id).is_some();
    let mut letters = answers.into_iter().map(|(answered, text, note, paths)| {
        let (text, paths) = match chat && !paths.is_empty() {
            true => (super::questions::without_attached(&text, &paths), paths),
            false => (text, Vec::new()),
        };
        Letter {
            kind: MessageKind::Answer,
            from_id: Sender::Person.id().to_owned(),
            from_name: Sender::Person.name().to_owned(),
            cli: "person".to_owned(),
            text,
            at: epoch_ms(),
            note: Some(note),
            answers: Some(answered),
            puts: None,
            paths,
            waits: false,
            awaited: false,
            prompt_wake: false,
            calm: None,
            consult_hop: None,
            group: None,
            coalesce: None,
        }
    });
    let mut letter = letters.next().ok_or("there is no answer to send")?;
    let rest: Vec<Letter> = letters.collect();
    if rest.is_empty() {
        return Box::pin(deliver(core, &target, letter)).await;
    }
    if target.reach == Reach::Remote {
        let mut delivered = carry(core, "", &target, letter, None, None).await?;
        for letter in rest {
            delivered = carry(core, "", &target, letter, None, None).await?;
        }
        return Ok(delivered);
    }
    note_open_calls(core, &target.agent_id, &mut letter);
    let text = std::iter::once(&letter)
        .chain(&rest)
        .map(wrapped)
        .collect::<Vec<_>>()
        .join("\n\n");
    letter
        .paths
        .extend(rest.into_iter().flat_map(|rest| rest.paths));
    Box::pin(deliver_as(core, &target, letter, text)).await
}

/// The agent `to`, unless it has stopped or is gone.
async fn running(core: &Arc<Core>, to: String) -> Result<Listed, String> {
    let core = core.clone();
    blocking(move || {
        listed(&core)
            .into_iter()
            .find(|agent| agent.agent_id == to && agent.reach != Reach::Stopped)
            .ok_or_else(|| "that agent is not running".into())
    })
    .await
    .map_err(|error| error.to_string())
}

/// Whether a message to `to` would reach a running agent.
pub(crate) async fn reachable(core: &Arc<Core>, to: &str) -> bool {
    running(core, to.to_owned()).await.is_ok()
}

/// The id a message reaches `to` by now, reopening it as it was when it had closed here.
pub(crate) async fn reopened(core: &Arc<Core>, to: &str) -> Option<String> {
    if reachable(core, to).await {
        return Some(to.to_owned());
    }
    core.workspaces().closed_agent(to)?;
    match super::launching::reopen_agent(core, to.to_owned()).await {
        Ok(taken) => reachable(core, &taken.agent_id)
            .await
            .then_some(taken.agent_id),
        Err(error) => {
            eprintln!("sikemux core: {to} had closed and did not reopen: {error}");
            None
        }
    }
}

/// Hands an agent a note from Sikemux's board about its cards. Fails when the
/// agent has stopped or is gone.
pub(crate) async fn from_board(
    core: &Arc<Core>,
    to: String,
    text: String,
    note: String,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    super::mail::taint_for_untrusted_envelope(core, &target.agent_id, &text);
    let letter = Letter::from_sender(Sender::Board, MessageKind::Message, text, Some(note));
    deliver(core, &target, letter).await
}

/// Hands an agent the prompt of a trigger it set, waking it first when it sleeps, unless it
/// sleeps since the person stopped everything. If waking fails (for example under critical memory
/// pressure), the trigger stays in the agent's mailbox and retries automatically.
pub(crate) async fn from_trigger(
    core: &Arc<Core>,
    to: String,
    text: String,
    note: String,
) -> Result<Value, String> {
    from_trigger_coalescing(core, to, text, note, None).await
}

/// Like [`from_trigger`], with an optional `coalesce` key so repeated firings of a recurring
/// interval trigger replace an already-waiting copy instead of flooding the mailbox.
pub(crate) async fn from_trigger_coalescing(
    core: &Arc<Core>,
    to: String,
    text: String,
    note: String,
    coalesce: Option<String>,
) -> Result<Value, String> {
    from_trigger_delivery(core, to, text, note, coalesce, false).await
}

/// Like [`from_trigger_coalescing`], with `prompt_wake` choosing the short idle settle delay
/// (`SETTLE_MS`) for one-shot or explicitly waited triggers instead of 30 s coalescing.
pub(crate) async fn from_trigger_delivery(
    core: &Arc<Core>,
    to: String,
    text: String,
    note: String,
    coalesce: Option<String>,
    prompt_wake: bool,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    super::mail::taint_for_untrusted_envelope(core, &target.agent_id, &text);
    let mut letter = Letter::from_sender(Sender::Trigger, MessageKind::Message, text, Some(note));
    letter.coalesce = coalesce;
    letter.prompt_wake = prompt_wake;
    deliver(core, &target, letter).await
}

/// A trigger's text as the letter its agent reads, for work handed to it with a prompt.
pub(crate) fn trigger_letter(text: String, note: String) -> String {
    wrapped(&Letter::from_sender(
        Sender::Trigger,
        MessageKind::Message,
        text,
        Some(note),
    ))
}

/// Hands an agent a note from Sikemux itself, about work it shares with
/// other agents. Fails when the agent has stopped or is gone.
pub(crate) async fn from_sikemux(
    core: &Arc<Core>,
    to: String,
    text: String,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    let letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Notice,
        text,
        Some("Sent by Sikemux itself, not by the person or another agent.".to_owned()),
    );
    deliver(core, &target, letter).await
}

/// Gives an agent work from Sikemux itself, starting a turn when it is at rest, where a notice
/// would be dropped; `why` says to the agent what Sikemux sends it for. Fails when the agent has
/// stopped or is gone.
pub(crate) async fn work_from_sikemux(
    core: &Arc<Core>,
    to: String,
    text: String,
    why: &str,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    let letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Message,
        text,
        Some(format!(
            "Sent by Sikemux itself {why}, not by the person or another agent."
        )),
    );
    deliver(core, &target, letter).await
}

/// Hands an agent the step the person took on its turn's line with one click. It starts a turn
/// when the agent is at rest. The words are Sikemux's for that step, not the person's, so they
/// answer no call and are not kept as what the person said.
pub(crate) async fn step_from_person(
    core: &Arc<Core>,
    to: String,
    text: String,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    person_wrote(core, &target.agent_id);
    let mut letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Message,
        text,
        Some("Sent by Sikemux because the person took this step on your turn's line with one click; the words are Sikemux's, not theirs.".to_owned()),
    );
    letter.awaited = true;
    deliver(core, &target, letter).await
}

pub(crate) async fn browser_handoff_from_person(
    core: &Arc<Core>,
    to: String,
    text: String,
) -> Result<Value, String> {
    let target = {
        let core = core.clone();
        blocking(move || {
            listed(&core)
                .into_iter()
                .find(|agent| agent.agent_id == to)
                .ok_or_else(|| "that agent is gone".into())
        })
        .await
        .map_err(|error| error.to_string())?
    };
    person_wrote(core, &target.agent_id);
    core.workspaces().woke(&target.agent_id);
    let mut letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Message,
        text,
        Some(
            "Sent by Sikemux because the person handed this live browser tab to you from the desk."
                .to_owned(),
        ),
    );
    letter.awaited = true;
    letter.waits = true;
    deliver(core, &target, letter).await
}

/// Sends an agent back to work its turn ended on, saying `why`. It starts a turn when the agent is
/// at rest, where a notice would be dropped. Fails when the agent has stopped or is gone.
pub(crate) async fn send_back(
    core: &Arc<Core>,
    to: String,
    text: String,
    why: &str,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    let letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Message,
        text,
        Some(why.to_owned()),
    );
    deliver(core, &target, letter).await
}

/// Tells an agent what came of something it waited on the person for, as [`for_person`] does,
/// but waits for it when it has stopped. Fails only when it is gone.
pub(crate) async fn for_person_waiting(
    core: &Arc<Core>,
    to: String,
    text: String,
) -> Result<Value, String> {
    let target = {
        let core = core.clone();
        blocking(move || {
            listed(&core)
                .into_iter()
                .find(|agent| agent.agent_id == to)
                .ok_or_else(|| "that agent is gone".into())
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let mut letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Message,
        text,
        Some(
            "Sent by Sikemux with the person's answer about an action it held for them.".to_owned(),
        ),
    );
    letter.waits = true;
    letter.awaited = true;
    deliver(core, &target, letter).await
}

/// Tells an agent what the person decided about something of its that
/// Sikemux held for them, which starts a turn when it is at rest. Fails when
/// the agent has stopped or is gone.
pub(crate) async fn for_person(
    core: &Arc<Core>,
    to: String,
    text: String,
) -> Result<Value, String> {
    let target = running(core, to).await?;
    let mut letter = Letter::from_sender(
        Sender::Sikemux,
        MessageKind::Message,
        text,
        Some(
            "Sent by Sikemux with the person's answer about an action it held for them.".to_owned(),
        ),
    );
    letter.awaited = true;
    deliver(core, &target, letter).await
}

/// Drops the messages holding `mark` that still wait for the agent.
pub(crate) fn withdraw(core: &Core, agent_id: &str, mark: &str) {
    if !is_waiting(core, agent_id, mark) {
        return;
    }
    let withdrawn = core.harness().mailbox.change(|state| {
        let Some(waiting) = state.waiting.get_mut(agent_id) else {
            return Vec::new();
        };
        let (withdrawn, kept) = std::mem::take(waiting)
            .into_iter()
            .partition(|queued| queued.mark.as_deref() == Some(mark));
        *waiting = kept;
        withdrawn
    });
    log(core, agent_id, &withdrawn, MessageOutcome::Dropped);
}

/// Whether the message known by `mark` still waits for the agent's turn to end.
pub(crate) fn is_waiting(core: &Core, agent_id: &str, mark: &str) -> bool {
    core.harness()
        .mailbox
        .state
        .locked()
        .waiting
        .get(agent_id)
        .is_some_and(|waiting| {
            waiting
                .iter()
                .any(|queued| queued.mark.as_deref() == Some(mark))
        })
}

/// Runs `read` off the async threads on the project at `project`, which must be an absolute
/// path, under the project's own path.
async fn in_project<T: Send + 'static>(
    core: &Arc<Core>,
    project: &str,
    read: impl FnOnce(&Core, String) -> T + Send + 'static,
) -> CoreResult<T> {
    let path = Path::new(project);
    if !path.is_absolute() {
        return Err("project must be the project's absolute path".into());
    }
    let (core, path) = (core.clone(), path.to_owned());
    blocking(move || {
        let project = core.workspaces().project_of(&path);
        Ok(read(&core, project))
    })
    .await
}

/// The project's log of messages between agents, newest first, under the
/// project's own path, which keys it in the inbox's `agentMessages`.
pub(crate) async fn agent_messages(
    core: &Arc<Core>,
    params: AgentMessagesParams,
) -> CoreResult<Value> {
    let limit = params.limit;
    in_project(core, &params.project, move |core, project| {
        let entries = logged(core, &project, limit);
        json!({ "project": project, "entries": entries })
    })
    .await
}
