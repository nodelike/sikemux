use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_calls::messages::MessageKind;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::format::{joined, read_as, render_queued, Letter, Sender};
use super::log::MessageOutcome;
use super::mailbox::{
    awaited, by_person, put_back, settle_ms, Admitted, Held, Mailbox, Origin, Pasted, Queued, State,
};
use super::{
    at_name, carry, log, ENTER_AFTER_PASTE, MAX_MISSED_PASTES, MESSAGING_TOOLS, MID_TURN_RETRY_MS,
    PAIR_WINDOW_MS, SETTLE_MS, TURN_OUTPUT_MS, WAKE_RETRY_MS,
};
use crate::server::changed::{ChangedCore, What};
use crate::server::chat::{self, Delivery};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::roster::{Listed, Reach};
use crate::server::serving::{ServeCore, ServeParts};
use crate::server::session::{self, Session};
use crate::server::wake::sooner;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{agent, agent_stop, finished, hosts, launching, Core, CoreResult};

pub(super) async fn deliver(
    core: &Arc<Core>,
    target: &Listed,
    mut letter: Letter,
) -> Result<Value, String> {
    let text = read_as(core, &target.agent_id, &mut letter);
    Box::pin(deliver_as(core, target, letter, text)).await
}

/// Delivers `text` in place of `letter`'s own, such as several answers read
/// as one message.
pub(super) async fn deliver_as(
    core: &Arc<Core>,
    target: &Listed,
    mut letter: Letter,
    text: String,
) -> Result<Value, String> {
    if target.reach == Reach::Remote {
        return carry(core, "", target, letter, None, None).await;
    }
    letter.awaited |= agent_stop::may_start(core, &letter.from_id, &target.agent_id);
    let mut queued = Queued {
        text,
        origin: Some(Origin {
            from: letter.from_id.clone(),
            kind: letter.kind,
            awaited: letter.awaited,
            prompt_wake: letter.prompt_wake,
            calm: letter.calm,
            group: letter.group.clone(),
        }),
        mark: letter.puts.clone(),
        paths: letter.paths.clone(),
        coalesce: letter.coalesce.clone(),
        delayed_since: None,
        coalesced: 0,
        after_turn: false,
    };
    let edge =
        (Sender::of(&letter.from_id).is_none() && letter.from_id != target.agent_id).then(|| {
            let cross_host = core.hosts().team.get(&letter.from_id).is_some()
                || core.hosts().peers.get(&letter.from_id).is_some();
            (
                letter.from_id.clone(),
                (!letter.from_name.is_empty()).then(|| letter.from_name.clone()),
                letter.kind,
                letter.text.clone(),
                letter.at,
                cross_host,
            )
        });
    let handed = handed(core, target, letter, &mut queued).await;
    let outcome = handed
        .as_ref()
        .map_or(MessageOutcome::Refused, |(_, outcome)| *outcome);
    if !matches!(
        outcome,
        MessageOutcome::Refused | MessageOutcome::Repeat | MessageOutcome::Dropped
    ) {
        if let Some((from_id, from_name, kind, body, at_ms, cross_host)) = edge {
            crate::server::swarm_safety::record_message_edge(
                core,
                from_id,
                from_name,
                target.agent_id.clone(),
                target.name.clone(),
                kind,
                &body,
                at_ms,
                cross_host,
            );
        }
    }
    log(core, &target.agent_id, [&queued], outcome);
    handed.map(|(answer, _)| answer)
}

/// Hands `letter` to its agent, or leaves it waiting for the agent, and says
/// what became of it.
async fn handed(
    core: &Arc<Core>,
    target: &Listed,
    letter: Letter,
    queued: &mut Queued,
) -> Result<(Value, MessageOutcome), String> {
    let name = target
        .name
        .as_deref()
        .map(at_name)
        .unwrap_or_else(|| target.agent_id.clone());
    let lead_hint = if letter.kind == MessageKind::Message
        && core.names().reports_to(&letter.from_id).as_deref() == Some(target.agent_id.as_str())
    {
        " For a final report, end your turn with it instead of calling agent_send."
    } else {
        ""
    };
    let answer = |delivery: &str, note: String| json!({ "to": name, "agentId": target.agent_id, "delivery": delivery, "note": note });
    let mailbox = &core.harness().mailbox;
    match mailbox.admit(&letter, &target.agent_id, &name)? {
        Admitted::Yes => {}
        Admitted::Repeat { seconds_ago } => {
            return Ok((
                answer(
                    "repeat",
                    format!(
                    "You sent {name} the same text {seconds_ago} s ago, so it was not sent again."
                ),
                ),
                MessageOutcome::Repeat,
            ))
        }
        Admitted::Held => {
            let dropped = mailbox.hold(&letter.from_id, &target.agent_id, queued.clone());
            log(core, &target.agent_id, &dropped, MessageOutcome::Dropped);
            return Ok((
                answer(
                    "held",
                    format!("You and {name} keep messaging each other without either doing other work, so Sikemux holds this and has asked the person. It goes to {name} once one of you does other work or the person writes to one of you; carry on with your own work."),
                ),
                MessageOutcome::Waiting,
            ));
        }
    }
    if Sender::of(&letter.from_id) == Some(Sender::Person) {
        person_wrote(core, &target.agent_id);
    } else if agent_stop::may_start(core, &letter.from_id, &target.agent_id) {
        core.inbox().may_start(&target.agent_id);
    }
    if letter.kind == MessageKind::Report {
        mailbox.note_reported(&letter.from_id, &target.agent_id);
    }
    let mut woke = "";
    let not_woken;
    let mut held = None;
    let mut reach = target.reach;
    let stopped_by = core.inbox().stopped_by(&target.agent_id);
    let notice = letter.kind == MessageKind::Notice && stopped_by.is_none();
    let halted = stopped_by.map(|by| {
        let by = core.names().name_or_id(&by);
        format!("was stopped by @{by} and starts again only for it, a lead above it or the person")
    });
    let from_trigger = Sender::of(&letter.from_id) == Some(Sender::Trigger);
    let mut wake_delayed = false;
    let urgent_report = letter.kind == MessageKind::Report && letter.calm.is_none();
    let wake_stopped = target.reach == Reach::Stopped
        && urgent_report
        && core.workspaces().agent(&target.agent_id).is_some();
    match target.reach {
        Reach::Stopped
            if !wake_stopped
                && (letter.answers.is_some()
                    || letter.kind == MessageKind::Report
                    || letter.waits) =>
        {
            held = Some("has stopped")
        }
        Reach::Stopped if !wake_stopped => {
            return Err(format!(
                "{name} has stopped; it gets messages again once the person opens it"
            ))
        }
        Reach::Chat | Reach::Terminal | Reach::Asleep | Reach::Stopped
            if crate::server::swarm_safety::is_frozen(core)
                && Sender::of(&letter.from_id) != Some(Sender::Person) =>
        {
            if target.reach == Reach::Asleep {
                wake_delayed = true;
            }
            held = Some("is frozen while the swarm is paused")
        }
        Reach::Chat | Reach::Terminal | Reach::Asleep | Reach::Stopped if halted.is_some() => {
            held = halted.as_deref()
        }
        Reach::Chat | Reach::Terminal | Reach::Asleep | Reach::Stopped if letter.calm.is_some() => {
            held = Some("reads calm reports with its next turn")
        }
        Reach::Chat | Reach::Terminal => {}
        Reach::Asleep if notice => held = Some("is asleep"),
        Reach::Asleep
            if !core.window().is_open()
                && core.hosts().team.get(&letter.from_id).is_none()
                && core.hosts().peers.get(&letter.from_id).is_none()
                && !urgent_report
                && !from_trigger =>
        {
            held = Some("is asleep while Sikemux is closed")
        }
        Reach::Asleep | Reach::Stopped
            if core.workspaces().held(&target.agent_id) && !lifts_hold(core, &letter) =>
        {
            held = Some("was put to sleep when the person stopped everything")
        }
        Reach::Asleep | Reach::Stopped => {
            let throttled_backoff = mailbox
                .state
                .locked()
                .wake_failed
                .get(&target.agent_id)
                .copied()
                .filter(|failure| {
                    !failure.fatal && failure.throttled && failure.at + WAKE_RETRY_MS > epoch_ms()
                });
            if throttled_backoff.is_some() {
                wake_delayed = true;
                not_woken =
                    "is asleep while wake is throttled; Sikemux retries once capacity frees"
                        .to_owned();
                held = Some(not_woken.as_str());
            } else {
                let woken = match launching::wake(core, target.agent_id.clone()).await {
                    Ok(()) => Ok(()),
                    Err(error) if is_throttle_wake_error(&error.to_string()) => Err(error),
                    Err(_) => launching::wake(core, target.agent_id.clone()).await,
                };
                match woken {
                    Ok(()) => {
                        mailbox.state.locked().wake_failed.remove(&target.agent_id);
                        woke = " Sikemux woke it first.";
                        reach = if core.agent_session(&target.agent_id).is_some() {
                            Reach::Terminal
                        } else {
                            Reach::Chat
                        };
                    }
                    Err(error) => {
                        wake_delayed = true;
                        let reason = error.to_string();
                        let throttled = is_throttle_wake_error(&reason);
                        let fatal = note_wake_failed(core, &target.agent_id, &reason);
                        let state = if target.reach == Reach::Stopped {
                            "has stopped"
                        } else {
                            "is asleep"
                        };
                        not_woken = if fatal {
                            format!("{state} and could not wake ({reason})")
                        } else if throttled {
                            format!(
                                "{state} and could not wake ({reason}); Sikemux retries once capacity frees"
                            )
                        } else {
                            format!(
                                "{state} and did not wake twice ({reason}); Sikemux tries again within a minute"
                            )
                        };
                        held = Some(not_woken.as_str());
                    }
                }
            }
        }
        Reach::Remote => return Err(format!("{name} runs on another host")),
    }
    if !notice && !from_trigger {
        mailbox.note_sent(&letter, &target.agent_id);
    }

    let mut delivering_guard = None;
    if held.is_none() {
        let mut state = mailbox.state.locked();
        if state
            .waiting
            .get(&target.agent_id)
            .is_some_and(|waiting| waiting.iter().any(Queued::is_urgent))
        {
            held = Some("already has messages waiting");
        } else if reach == Reach::Terminal {
            if state.delivering.contains(&target.agent_id) {
                held = Some("is taking another message");
            }
        } else if state.delivering.insert(target.agent_id.clone()) {
            state
                .offered
                .entry(target.agent_id.clone())
                .or_default()
                .push(vec![queued.clone()]);
            delivering_guard = Some(DeliveringGuard {
                mailbox,
                agent_id: target.agent_id.clone(),
            });
        } else {
            held = Some("is taking another message");
        }
    }
    if held.is_none() {
        let delivered = match reach {
            Reach::Terminal => ready_terminal(
                core,
                &target.agent_id,
                settle_ms(core, &target.agent_id, [&*queued]),
            )
            .map(|terminal| {
                paste(core, &target.agent_id, terminal, vec![queued.clone()]);
                MessageOutcome::Typed
            }),
            _ => {
                let one = std::slice::from_ref(queued);
                let turn_seq = core
                    .chats()
                    .get(&target.agent_id)
                    .filter(|chat| chat.turn_running())
                    .map(|chat| chat.turn_seq());
                let handed = hand(core, &target.agent_id, one).await;
                if !matches!(handed, Ok(Delivery::Steered)) {
                    let mut state = mailbox.state.locked();
                    state.take_offered(&target.agent_id, &joined(one));
                }
                record_hand_outcome(core, mailbox, &target.agent_id, turn_seq, &handed, false);
                drop(delivering_guard);
                handed
                    .map(|delivered| match delivered {
                        Delivery::Steered => MessageOutcome::Steered,
                        _ => MessageOutcome::NewTurn,
                    })
                    .map_err(HandError::reason)
            }
        };
        match delivered {
            Ok(MessageOutcome::Steered) => {
                return Ok((
                    answer(
                        "steered",
                        format!(
                            "{name} is working and reads this at its next step.{woke}{lead_hint}"
                        ),
                    ),
                    MessageOutcome::Steered,
                ))
            }
            Ok(outcome) => {
                return Ok((
                    answer(
                        "newTurn",
                        format!(
                            "{name} was idle and started a turn to read this.{woke}{lead_hint}"
                        ),
                    ),
                    outcome,
                ))
            }
            Err(busy) => held = Some(busy),
        }
    }
    if notice {
        let busy = held.unwrap_or_default();
        return Ok((
            answer(
                "dropped",
                format!(
                    "{name} {busy}, and a notice is only worth reading at once, so it was dropped."
                ),
            ),
            MessageOutcome::Dropped,
        ));
    }
    if from_trigger && wake_delayed {
        queued.delayed_since = Some(letter.at);
    }
    let (waiting, superseded) = mailbox.wait(&target.agent_id, queued.clone());
    log(core, &target.agent_id, &superseded, MessageOutcome::Dropped);
    let busy = held.unwrap_or_default();
    Ok((
        answer(
            "waiting",
            format!("{name} {busy}, so it gets this once it is free, with any others waiting ({waiting} now).{woke}{lead_hint}"),
        ),
        MessageOutcome::Waiting,
    ))
}

/// Whether this letter may wake an agent held since the person stopped everything: the person
/// wrote it, or an agent they have set going again did. Mail left from the stop never may.
fn lifts_hold(core: &Core, letter: &Letter) -> bool {
    match Sender::of(&letter.from_id) {
        Some(sender) => sender == Sender::Person,
        None => {
            core.workspaces().agent(&letter.from_id).is_some()
                && !core.workspaces().held(&letter.from_id)
        }
    }
}

/// When the agent will have rested `settle_ms` since its last turn, unless it has.
fn rests_until(core: &Core, agent_id: &str, settle_ms: u64) -> Option<u64> {
    core.seen()
        .rested_at(agent_id)
        .map(|at| at + settle_ms)
        .filter(|until| *until > epoch_ms())
}

fn rested(core: &Core, agent_id: &str, settle_ms: u64) -> bool {
    rests_until(core, agent_id, settle_ms).is_none()
}

fn record_chief_wake(core: &Core, agent_id: &str) {
    if !core.workspaces().is_chief(agent_id) {
        return;
    }
    let harness = core
        .workspaces()
        .agent(agent_id)
        .map(|agent| agent.provider)
        .unwrap_or_else(|| "all".to_owned());
    core.activity_log().record_chief_wake(&harness);
}

const REFUSED_MID_TURN: &str = "is working and cannot read messages mid-turn";

enum HandError {
    Transient(&'static str),
    Backoff(&'static str),
    Unsteerable(&'static str),
}

impl HandError {
    fn reason(self) -> &'static str {
        match self {
            Self::Transient(reason) | Self::Backoff(reason) | Self::Unsteerable(reason) => reason,
        }
    }
}

fn record_hand_outcome(
    core: &Core,
    mailbox: &Mailbox,
    agent_id: &str,
    turn_seq: Option<u64>,
    handed: &Result<Delivery, HandError>,
    backoff_transient_mid_turn: bool,
) {
    match handed {
        Ok(_) => {
            mailbox.state.locked().refused_until.remove(agent_id);
        }
        Err(HandError::Unsteerable(_)) => {
            if let Some(seq) = turn_seq {
                if core
                    .chats()
                    .get(agent_id)
                    .is_some_and(|chat| chat.turn_running() && chat.turn_seq() == seq)
                {
                    mailbox
                        .state
                        .locked()
                        .unsteered
                        .insert(agent_id.to_owned(), seq);
                }
            }
        }
        Err(HandError::Backoff(_)) => {
            let backoff = if core
                .chats()
                .get(agent_id)
                .is_some_and(|chat| chat.turn_running())
            {
                MID_TURN_RETRY_MS
            } else {
                SETTLE_MS
            };
            mailbox
                .state
                .locked()
                .refused_until
                .insert(agent_id.to_owned(), epoch_ms().saturating_add(backoff));
        }
        Err(HandError::Transient(_)) => {
            if backoff_transient_mid_turn
                && core
                    .chats()
                    .get(agent_id)
                    .is_some_and(|chat| chat.turn_running())
            {
                mailbox.state.locked().refused_until.insert(
                    agent_id.to_owned(),
                    epoch_ms().saturating_add(MID_TURN_RETRY_MS),
                );
            }
        }
    }
}

/// Hands `queued` to the chat as one message, or says why it cannot take it
/// now.
async fn hand(core: &Core, agent_id: &str, queued: &[Queued]) -> Result<Delivery, HandError> {
    let chat = core
        .chats()
        .get(agent_id)
        .ok_or(HandError::Transient("is not running"))?;
    if !chat.is_ready() {
        chat.start_agent();
        return Err(HandError::Transient("is still starting"));
    }
    if chat.message_waiting() {
        return Err(HandError::Transient("has a prompt waiting"));
    }
    if chat.turn_running() && !queued.iter().any(Queued::is_urgent) {
        return Err(HandError::Transient("is working"));
    }
    if !chat.turn_running() && !rested(core, agent_id, settle_ms(core, agent_id, queued)) {
        return Err(HandError::Transient("has just finished a turn"));
    }
    let paths: Vec<String> = queued
        .iter()
        .flat_map(|queued| queued.paths.clone())
        .collect();
    let person = by_person(queued);
    match chat::letter(core, agent_id, joined(queued), paths, person).await {
        Ok(Delivery::NewTurn) => {
            if !person {
                record_chief_wake(core, agent_id);
            }
            Ok(Delivery::NewTurn)
        }
        Ok(Delivery::Steered) => Ok(Delivery::Steered),
        Ok(Delivery::TurnEnded) => {
            if chat.turn_running() {
                Err(HandError::Backoff("has just finished a turn"))
            } else {
                Err(HandError::Transient("has just finished a turn"))
            }
        }
        Ok(Delivery::Busy) => Err(HandError::Backoff("is busy right now")),
        Ok(Delivery::Refused) => {
            if chat.turn_running() {
                Err(HandError::Unsteerable(REFUSED_MID_TURN))
            } else {
                Err(HandError::Backoff(REFUSED_MID_TURN))
            }
        }
        Err(_) => Err(HandError::Backoff("is not running")),
    }
}

/// The terminal of an agent that waits for a prompt, or why it cannot take
/// one now.
fn ready_terminal(
    core: &Core,
    agent_id: &str,
    settle_ms: u64,
) -> Result<Arc<Session>, &'static str> {
    let terminal = core
        .agent_session(agent_id)
        .ok_or("no longer has a terminal")?;
    if !agent::takes_prompt(core, &terminal) {
        let idle = terminal
            .agent
            .as_ref()
            .is_some_and(agent::AgentActivity::idle);
        return Err(if idle {
            "is still starting in its terminal"
        } else {
            "is working in its terminal"
        });
    }
    if !rested(core, agent_id, settle_ms) {
        return Err("has just finished a turn");
    }
    Ok(terminal)
}

/// Types `texts` into the agent's terminal as one pasted prompt. They count
/// as delivered only once the agent is seen to take them, and wait again if
/// it does not; Enter is held back from a permission prompt that came up
/// meanwhile.
fn paste(core: &Arc<Core>, agent_id: &str, terminal: Arc<Session>, texts: Vec<Queued>) {
    let typed = session::pasted(&terminal, &joined(&texts));
    core.harness().mailbox.change(|state| {
        state.delivering.insert(agent_id.to_owned());
        state.pasted.insert(
            agent_id.to_owned(),
            Pasted {
                texts,
                entered_at: None,
            },
        );
    });
    agent::note_input(core, &terminal, b"\r");
    session::queue_input(&terminal, typed, session::Typist::Other, Box::new(drop));
    let (core, agent_id) = (core.clone(), agent_id.to_owned());
    sikemux_base::runtime::spawn_task(async move {
        tokio::time::sleep(ENTER_AFTER_PASTE).await;
        let pending = core
            .harness()
            .mailbox
            .state
            .locked()
            .pasted
            .get(&agent_id)
            .is_some_and(|pasted| pasted.entered_at.is_none());
        if !pending {
            return;
        }
        if agent::asks_now(&core, &terminal) {
            unpasted(&core, &agent_id);
            return;
        }
        session::queue_input(
            &terminal,
            b"\r".to_vec(),
            session::Typist::Other,
            Box::new(drop),
        );
        entered(&core, &agent_id);
    });
}

/// Enter went after the paste.
pub(super) fn entered(core: &Core, agent_id: &str) {
    if let Some(pasted) = core
        .harness()
        .mailbox
        .state
        .locked()
        .pasted
        .get_mut(agent_id)
    {
        pasted.entered_at = Some(core.uptime_ms());
    }
}

/// The paste the agent did not take waits again, ahead of the rest.
fn unpasted(core: &Core, agent_id: &str) {
    let returned = core.harness().mailbox.change(|state| {
        state.delivering.remove(agent_id);
        let pasted = state.pasted.remove(agent_id)?;
        put_back(state, agent_id, pasted.texts.clone());
        *state.missed_pastes.entry(agent_id.to_owned()).or_default() += 1;
        Some(pasted.texts)
    });
    log(
        core,
        agent_id,
        returned.iter().flatten(),
        MessageOutcome::Returned,
    );
}

/// Types what the person wrote to a terminal agent into its terminal once its CLI takes a
/// prompt, waking it on its saved session first when its terminal has ended.
pub(crate) fn from_person(core: &Arc<Core>, agent_id: &str, text: String) -> CoreResult<()> {
    let text = session::typable(&text).ok_or("there is nothing to send")?;
    worked(core, agent_id);
    person_wrote(core, agent_id);
    crate::server::now::asks::asked(core, agent_id, &text, &[], None);
    let group_headers = super::group::status_headers_for_lead(core, agent_id);
    let text = if group_headers.is_empty() {
        text
    } else {
        format!("{}\n\n{text}", group_headers.join("\n"))
    };
    let text = match core.harness().questions.open_calls_note(agent_id, |id| {
        use crate::server::repo_state::RepoParts as _;
        core.person_calls().question_snoozed_until(id)
    }) {
        Some(note) => format!("{text}\n\n{note}"),
        None => text,
    };
    let mailbox = &core.harness().mailbox;
    mailbox.wait(
        agent_id,
        Queued {
            text,
            origin: None,
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    mailbox.wake.now();
    Ok(())
}

/// The person wrote to the agent: keep any waiting background triggers/messages for after their
/// turn instead of racing ahead of or steering into their prompt.
pub(crate) fn person_wrote(core: &Core, agent_id: &str) {
    core.seen().person_wrote(agent_id);
    core.inbox().may_start(agent_id);
    core.harness().questions.steered(agent_id);
    core.space().taint().clear_external_chat(agent_id);
    crate::server::peer_a2a::arm_pull_drain(core, agent_id);
    let mailbox = &core.harness().mailbox;
    mailbox.clear_consult_hop(agent_id);
    {
        let mut state = mailbox.state.locked();
        let mut deferred = false;
        if let Some(waiting) = state.waiting.get_mut(agent_id) {
            for queued in waiting.iter_mut() {
                if !queued.is_calm() && !awaited([&*queued]) {
                    queued.after_turn = true;
                    deferred = true;
                }
            }
        }
        if deferred {
            state
                .prompt_until
                .insert(agent_id.to_owned(), epoch_ms().saturating_add(SETTLE_MS));
        }
    }
    core.changed(What::View);
}

/// The agent did something besides messaging other agents, which ends any
/// loop it was in: the messages held between it and another agent go on.
pub(crate) fn worked(core: &Core, agent_id: &str) {
    let mailbox = &core.harness().mailbox;
    let now = epoch_ms();
    let looped = {
        let mut state = mailbox.state.locked();
        state
            .worked
            .retain(|_, at| now.saturating_sub(*at) < PAIR_WINDOW_MS);
        state.worked.insert(agent_id.to_owned(), now);
        state
            .held
            .iter()
            .any(|held| held.from == agent_id || held.to == agent_id)
    };
    if !looped {
        return;
    }
    mailbox.change(|state| {
        let (released, kept): (Vec<Held>, Vec<Held>) = std::mem::take(&mut state.held)
            .into_iter()
            .partition(|held| held.from == agent_id || held.to == agent_id);
        state.held = kept;
        for held in released {
            state.waiting.entry(held.to).or_default().push(held.queued);
        }
    });
}

/// The agent called a tool, by the name its CLI gives it.
pub(crate) fn used_tool(core: &Core, agent_id: &str, tool: &str) {
    core.seen().used_tool(agent_id);
    core.stalls().worked(core, agent_id);
    if !MESSAGING_TOOLS
        .iter()
        .any(|messaging| tool.ends_with(messaging))
    {
        worked(core, agent_id);
        hosts::route::worked(core, agent_id);
    }
}

/// The terminal agent was seen at work on a turn or asking the person
/// during one, so it took what was pasted, if anything was.
pub(crate) fn prompt_taken(core: &Core, agent_id: &str) {
    let mailbox = &core.harness().mailbox;
    let taken = {
        let mut state = mailbox.state.locked();
        let entered = state
            .pasted
            .get(agent_id)
            .is_some_and(|pasted| pasted.entered_at.is_some());
        if !entered {
            return;
        }
        state.missed_pastes.remove(agent_id);
        state.delivering.remove(agent_id);
        let taken = state.pasted.remove(agent_id);
        mailbox.kept.save_soon(&state.record());
        taken
    };
    mailbox.wake.now();
    if taken
        .as_ref()
        .is_some_and(|pasted| !by_person(&pasted.texts))
    {
        record_chief_wake(core, agent_id);
    }
    log(
        core,
        agent_id,
        taken.iter().flat_map(|pasted| &pasted.texts),
        MessageOutcome::Delivered,
    );
}

/// The terminal agent came to rest, or stopped, after a turn. When the turn
/// followed a paste, it took the paste if it went on printing a while after
/// Enter, as a turn does; a swallowed Enter only redraws the prompt box. A
/// turn of its own makes it worth typing into again.
pub(crate) fn prompt_settled(core: &Core, agent_id: &str, last_output_ms: u64) {
    let entered_at = {
        let mut state = core.harness().mailbox.state.locked();
        match state.pasted.get(agent_id) {
            Some(pasted) => pasted.entered_at,
            None => {
                state.missed_pastes.remove(agent_id);
                return;
            }
        }
    };
    match entered_at {
        Some(at) if last_output_ms >= at + TURN_OUTPUT_MS => prompt_taken(core, agent_id),
        Some(_) => unpasted(core, agent_id),
        None => {}
    }
}

/// Whether `agent_id` is gone from this host (neither saved in the workspace, running as an
/// untracked chat/terminal, tracked as a live remote worker, waiting in the spawn queue, nor
/// currently booting under an admitted spawn permit).
fn agent_closed(core: &Core, agent_id: &str) -> bool {
    core.workspaces().closed(agent_id)
        && core.chats().get(agent_id).is_none()
        && core.agent_session(agent_id).is_none()
        && core.hosts().team.get(agent_id).is_none()
        && !super::super::swarm_safety::is_queued_agent(core, agent_id)
        && !super::super::swarm_safety::is_starting_agent(core, agent_id)
}

/// Gives each agent that has rested since its turn ended the messages
/// waiting for it, wakes an asleep chat that has some, and drops those for
/// agents that are gone. Runs when an agent's state or its messages change,
/// and again when an agent still resting from a turn is due.
pub(crate) fn settle(core: &Arc<Core>) {
    let mailbox = &core.harness().mailbox;
    show(core);
    let held: HashSet<String> = {
        let state = mailbox.state.locked();
        (state.waiting.keys())
            .chain(state.pasted.keys())
            .cloned()
            .collect()
    };
    for agent_id in held
        .into_iter()
        .filter(|agent_id| agent_closed(core, agent_id))
    {
        drop_waiting(core, &agent_id);
    }
    let pasted: Vec<String> = mailbox.state.locked().pasted.keys().cloned().collect();
    for agent_id in pasted {
        if core.agent_session(&agent_id).is_none() {
            unpasted(core, &agent_id);
        }
    }
    if crate::server::swarm_safety::is_frozen(core) {
        return;
    }
    let due: Vec<String> = {
        let mut state = mailbox.state.locked();
        let now = epoch_ms();
        let State {
            waiting,
            pasted,
            wake_failed,
            missed_pastes,
            delivering,
            unsteered,
            prompt_until,
            refused_until,
            ..
        } = &mut *state;
        unsteered.retain(|agent_id, _| waiting.contains_key(agent_id));
        prompt_until.retain(|agent_id, until| waiting.contains_key(agent_id) && *until > now);
        refused_until.retain(|agent_id, until| waiting.contains_key(agent_id) && *until > now);
        wake_failed.retain(|agent_id, _| waiting.contains_key(agent_id));
        missed_pastes
            .retain(|agent_id, _| waiting.contains_key(agent_id) || pasted.contains_key(agent_id));
        waiting
            .keys()
            .filter(|agent_id| !delivering.contains(*agent_id))
            .cloned()
            .collect()
    };
    let last: Vec<String> = mailbox
        .state
        .locked()
        .offered_last
        .keys()
        .cloned()
        .collect();
    for agent_id in last
        .into_iter()
        .filter(|agent_id| agent_closed(core, agent_id))
    {
        mailbox.state.locked().offered_last.remove(&agent_id);
    }
    let offered: Vec<String> = {
        let state = mailbox.state.locked();
        (state.offered.keys())
            .filter(|agent_id| !state.delivering.contains(*agent_id))
            .cloned()
            .collect()
    };
    for agent_id in offered {
        let at_work = (core.chats().get(&agent_id)).is_some_and(|chat| chat.turn_running());
        if !at_work {
            let mut state = mailbox.state.locked();
            if let Some(batches) = state.offered.remove(&agent_id) {
                state.offered_last.insert(agent_id, batches);
            }
            drop(state);
            finished::moved(core);
        }
    }
    let mut next = None;
    let (ready_barriers, barrier_next) = super::group::sweep_barriers(core, agent_closed);
    next = sooner(next, barrier_next);
    for (barrier, kind) in ready_barriers {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            super::group::deliver_group_digest(&core, &barrier, kind, None).await;
        });
    }
    for agent_id in due {
        if core.inbox().stopped_by(&agent_id).is_some() && !agent_closed(core, &agent_id) {
            continue;
        }
        if mailbox.has_calm_waiting_on_worker(&agent_id) {
            if let Some(until) = super::reports::recheck_calm_for_lead(core, &agent_id) {
                next = sooner(next, Some(until));
            }
        }
        if let Some(until) = mailbox
            .calm_until(&agent_id)
            .filter(|until| *until > epoch_ms())
        {
            next = sooner(next, Some(until));
            continue;
        }
        if !mailbox.has_urgent_waiting(&agent_id) {
            if let Some(until) = mailbox.prompt_until(&agent_id) {
                next = sooner(next, Some(until));
                continue;
            }
            if let Some(until) = super::reports::child_reporting_until(core, &agent_id) {
                next = sooner(next, until);
                continue;
            }
        }
        let rest = mailbox.rest_for(core, &agent_id);
        if let Some(chat) = core.chats().get(&agent_id) {
            if !chat.is_ready() {
                chat.start_agent();
                continue;
            }
            if chat.message_waiting() {
                next = sooner(next, Some(epoch_ms().saturating_add(SETTLE_MS)));
                continue;
            }
            if chat.turn_running() {
                // A turn someone else started reads what waits at its next step, as it
                // would a message sent now, rather than only once it has ended and rested.
                let seq = chat.turn_seq();
                let (unsteered_this_turn, retry_at) = {
                    let state = mailbox.state.locked();
                    (
                        state.unsteered.get(&agent_id).copied() == Some(seq),
                        state
                            .refused_until
                            .get(&agent_id)
                            .copied()
                            .filter(|until| *until > epoch_ms()),
                    )
                };
                if mailbox.has_urgent_waiting(&agent_id) && !unsteered_this_turn {
                    if let Some(until) = retry_at {
                        next = sooner(next, Some(until));
                    } else {
                        deliver_later(core, agent_id, Pending::Turn);
                    }
                }
                continue;
            }
            {
                let mut state = mailbox.state.locked();
                state.unsteered.remove(&agent_id);
                if state
                    .prompt_until
                    .get(&agent_id)
                    .is_none_or(|until| *until <= epoch_ms())
                {
                    if let Some(waiting) = state.waiting.get_mut(&agent_id) {
                        for queued in waiting.iter_mut() {
                            queued.after_turn = false;
                        }
                    }
                }
            }
            if let Some(until) = mailbox
                .state
                .locked()
                .refused_until
                .get(&agent_id)
                .copied()
                .filter(|until| *until > epoch_ms())
            {
                next = sooner(next, Some(until));
                continue;
            }
            match rests_until(core, &agent_id, rest) {
                Some(until) => next = sooner(next, Some(until)),
                None => deliver_later(core, agent_id, Pending::Chat),
            }
        } else if let Some(terminal) = core.agent_session(&agent_id) {
            if mailbox.missed_pastes(&agent_id) >= MAX_MISSED_PASTES
                || !agent::takes_prompt(core, &terminal)
            {
                continue;
            }
            match rests_until(core, &agent_id, rest) {
                Some(until) => next = sooner(next, Some(until)),
                None => {
                    let texts = mailbox.take(&agent_id);
                    if !texts.is_empty() {
                        paste(core, &agent_id, terminal, texts);
                    }
                }
            }
        } else if core.workspaces().agent(&agent_id).is_some_and(|agent| {
            agent.asleep || agent.terminal || mailbox.has_urgent_report(&agent_id)
        }) {
            let wake_when_closed =
                mailbox.has_urgent_report(&agent_id) || mailbox.has_trigger(&agent_id);
            if (!core.window().is_open() && !wake_when_closed) || core.workspaces().held(&agent_id)
            {
                continue;
            }
            let failed = mailbox.state.locked().wake_failed.get(&agent_id).copied();
            if failed.is_some_and(|failure| failure.fatal) {
                continue;
            }
            match failed.map(|failure| failure.at + WAKE_RETRY_MS) {
                Some(retry) if retry > epoch_ms() => next = sooner(next, Some(retry)),
                _ => deliver_later(core, agent_id, Pending::Asleep),
            }
        }
    }
    if let Some(next) = next {
        mailbox.wake.at(next);
    }
}

/// Drops every message waiting for the agent, pasted or held, unread. Answers how many there were.
pub(crate) fn drop_waiting(core: &Core, agent_id: &str) -> usize {
    let has_any = {
        let state = core.harness().mailbox.state.locked();
        state.pasted.contains_key(agent_id)
            || state.waiting.contains_key(agent_id)
            || state.missed_pastes.contains_key(agent_id)
            || state.offered.contains_key(agent_id)
            || state.offered_last.contains_key(agent_id)
    };
    if !has_any {
        return 0;
    }
    let dropped = core.harness().mailbox.change(|state| {
        state.missed_pastes.remove(agent_id);
        state.offered.remove(agent_id);
        state.offered_last.remove(agent_id);
        state.prompt_until.remove(agent_id);
        state.refused_until.remove(agent_id);
        state.unsteered.remove(agent_id);
        let pasted = state.pasted.remove(agent_id).map(|pasted| pasted.texts);
        if pasted.is_some() {
            state.delivering.remove(agent_id);
        }
        (pasted.into_iter().flatten())
            .chain(state.waiting.remove(agent_id).into_iter().flatten())
            .collect::<Vec<Queued>>()
    });
    log(core, agent_id, &dropped, MessageOutcome::Dropped);
    if !dropped.is_empty() {
        finished::moved(core);
    }
    dropped.len()
}

/// Puts the messages waiting for the chat in its feed, as it starts or wakes.
pub(crate) fn seed(core: &Core, feed: &crate::server::chat::feed::Feed, agent_id: &str) {
    feed.set_mail(waiting_texts(core, agent_id));
}

pub(crate) fn waiting_texts(core: &Core, agent_id: &str) -> Vec<String> {
    let state = core.harness().mailbox.state.locked();
    state
        .waiting
        .get(agent_id)
        .into_iter()
        .flatten()
        .map(render_queued)
        .collect()
}

/// Tells each chat whose waiting messages changed what waits for it now.
pub(super) fn show(core: &Core) {
    let agents: Vec<String> = {
        let mut state = core.harness().mailbox.state.locked();
        let now: HashSet<String> = state.waiting.keys().cloned().collect();
        let agents = now.union(&state.shown).cloned().collect();
        state.shown = now;
        agents
    };
    for agent_id in agents {
        if let Some(chat) = core.chats().get(&agent_id) {
            chat.feed.set_mail(waiting_texts(core, &agent_id));
        }
    }
}

struct DeliveringGuard<'a> {
    mailbox: &'a Mailbox,
    agent_id: String,
}

impl Drop for DeliveringGuard<'_> {
    fn drop(&mut self) {
        self.mailbox
            .state
            .locked()
            .delivering
            .remove(&self.agent_id);
        self.mailbox.wake.now();
    }
}

enum Pending {
    Chat,
    /// The chat is at work on a turn, which may take what waits.
    Turn,
    Asleep,
}

fn deliver_later(core: &Arc<Core>, agent_id: String, pending: Pending) {
    let mailbox = &core.harness().mailbox;
    if !mailbox.state.locked().delivering.insert(agent_id.clone()) {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let mailbox = &core.harness().mailbox;
        let _delivering = DeliveringGuard {
            mailbox,
            agent_id: agent_id.clone(),
        };
        match pending {
            Pending::Chat => {
                let texts = mailbox.take(&agent_id);
                if !texts.is_empty() {
                    mailbox
                        .state
                        .locked()
                        .offered
                        .entry(agent_id.clone())
                        .or_default()
                        .push(texts.clone());
                    let handed = hand(&core, &agent_id, &texts).await;
                    if !matches!(handed, Ok(Delivery::Steered)) {
                        let mut state = mailbox.state.locked();
                        state.take_offered(&agent_id, &joined(&texts));
                    }
                    match handed {
                        Ok(_) => {
                            mailbox.state.locked().refused_until.remove(&agent_id);
                            log(&core, &agent_id, &texts, MessageOutcome::Delivered);
                        }
                        Err(HandError::Backoff(_) | HandError::Unsteerable(_)) => {
                            mailbox
                                .state
                                .locked()
                                .refused_until
                                .insert(agent_id.clone(), epoch_ms().saturating_add(SETTLE_MS));
                            mailbox.put_back(&agent_id, texts);
                        }
                        Err(HandError::Transient(_)) => {
                            mailbox.put_back(&agent_id, texts);
                        }
                    }
                }
            }
            Pending::Turn => {
                let texts = mailbox.take_for_turn(&agent_id);
                if !texts.is_empty() {
                    let seq = core
                        .chats()
                        .get(&agent_id)
                        .filter(|chat| chat.turn_running())
                        .map(|chat| chat.turn_seq());
                    let handed = hand(&core, &agent_id, &texts).await;
                    if !matches!(handed, Ok(Delivery::Steered)) {
                        let mut state = mailbox.state.locked();
                        state.take_offered(&agent_id, &joined(&texts));
                    }
                    record_hand_outcome(&core, mailbox, &agent_id, seq, &handed, true);
                    match handed {
                        Ok(_) => log(&core, &agent_id, &texts, MessageOutcome::Delivered),
                        Err(_) => mailbox.put_back(&agent_id, texts),
                    }
                }
            }
            Pending::Asleep if core.workspaces().held(&agent_id) => {}
            Pending::Asleep => {
                let woke = launching::wake(&core, agent_id.clone()).await;
                match woke {
                    Ok(_) => {
                        mailbox.state.locked().wake_failed.remove(&agent_id);
                    }
                    Err(error) => {
                        note_wake_failed(&core, &agent_id, &error.to_string());
                    }
                }
            }
        }
    });
}

/// Retries asleep agents whose wake was held back by spawn throttling or memory pressure
/// now that spawn capacity is available again.
pub(crate) fn capacity_available(core: &Core) {
    let mailbox = &core.harness().mailbox;
    let cleared = {
        let mut state = mailbox.state.locked();
        if state.wake_failed.is_empty() {
            false
        } else {
            let before = state.wake_failed.len();
            state
                .wake_failed
                .retain(|_, failure| failure.fatal || !failure.throttled);
            state.wake_failed.len() != before
        }
    };
    if cleared {
        mailbox.wake.now();
    }
}

fn is_throttle_wake_error(reason: &str) -> bool {
    reason.starts_with("Spawn throttled for ")
        || reason.starts_with("Spawn governor queue is full")
        || reason.contains("Memory pressure is critical")
        || reason.contains("Unfreeze the swarm to start new agents.")
        || reason == "Queued spawn was cancelled"
}

/// Records a failed wake of an asleep agent: clears a dead resume session id, marks local CLI
/// auth-expired when auth failed, and notifies the worker's lead on fatal or repeated failures
/// so it never sits silently asleep forever.
pub(super) fn note_wake_failed(core: &Arc<Core>, agent_id: &str, reason: &str) -> bool {
    let missing_session = crate::acp::failure::session_gone(reason);
    let auth_expired = crate::server::hosts::machine::is_auth_expired_error(reason);
    let throttled = is_throttle_wake_error(reason);
    if missing_session {
        let _ = core
            .workspaces()
            .edit_agent(agent_id, |agent| agent.resume_id = None);
    }
    if auth_expired {
        if let Some(agent) = core.workspaces().agent(agent_id) {
            if agent.model_provider.is_none() {
                crate::server::hosts::machine::mark_local_auth_expired(core, &agent.provider, None);
            }
        }
    }
    let fatal = missing_session || auth_expired;
    let notify_lead =
        {
            let mut state = core.harness().mailbox.state.locked();
            let entry = state.wake_failed.entry(agent_id.to_owned()).or_insert(
                super::mailbox::WakeFailure {
                    at: 0,
                    attempts: 0,
                    fatal: false,
                    throttled: false,
                    lead_notified: false,
                },
            );
            entry.at = epoch_ms();
            entry.attempts = entry.attempts.saturating_add(1);
            entry.fatal |= fatal;
            entry.throttled = throttled && !entry.fatal;
            if !entry.lead_notified && (entry.fatal || entry.attempts >= 2) {
                entry.lead_notified = true;
                true
            } else {
                false
            }
        };
    if notify_lead {
        if let Some(lead) = core.names().reports_to(agent_id) {
            let core = core.clone();
            let worker = agent_id.to_owned();
            let reason = reason.to_owned();
            sikemux_base::runtime::spawn_task(async move {
                let text = format!("Could not wake to read your message: {reason}");
                if !super::group::fail_member(
                    &core,
                    &worker,
                    format!("wake failed: {reason}"),
                    Some(text.clone()),
                )
                .await
                {
                    super::report(&core, worker, lead, text).await;
                }
            });
        }
    }
    fatal
}
