use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_calls::messages::MessageKind;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::format::{digest, joined, wrapped, Letter, Sender};
use super::log::MessageLog;
use super::{
    AUTO_SETTLE_MS, CONSULT_HOP_WINDOW_MS, FILE, LOOP_MESSAGES, MAX_CONSULT_HOPS, MAX_HELD,
    MAX_WAITING, PAIR_LIMIT, PAIR_WINDOW_MS, REMOTE_UNREAD_MAX_MS, REPEAT_WINDOW_MS, REPORTED_MS,
    REPORT_DUE_MS, SETTLE_MS, TASK,
};
use crate::server::kept::Kept;
use crate::server::wake::Wake;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

/// The messages still waiting, as each agent reads them, kept in the data
/// folder.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MailboxRecord {
    waiting: HashMap<String, Vec<Queued>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    group_barriers: HashMap<String, super::group::GroupBarrier>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub(super) enum CalmWait {
    At { at: u64 },
    UntilWorkerIdle { capped_at: u64 },
}

impl CalmWait {
    fn due_at(self) -> u64 {
        match self {
            CalmWait::At { at } => at,
            CalmWait::UntilWorkerIdle { capped_at } => capped_at,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Origin {
    pub(super) from: String,
    pub(super) kind: MessageKind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) awaited: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) prompt_wake: bool,
    /// When a calm report may start the agent's turn; until then it rides on the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) calm: Option<CalmWait>,
    /// Optional completion-barrier group id this message belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) group: Option<String>,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// A message waiting for its agent, as the agent reads it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Queued {
    pub(super) text: String,
    /// Unknown for a message that came back unread.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) origin: Option<Origin>,
    /// What [`withdraw`] and [`is_waiting`] know it by: the question it puts, or [`TASK`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mark: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) paths: Vec<String>,
    /// Optional key for coalescing repeated waiting deliveries (e.g. recurring `Every` triggers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) coalesce: Option<String>,
    /// Earliest firing timestamp when delivery was held because an asleep chat could not wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) delayed_since: Option<u64>,
    /// Number of earlier waiting deliveries replaced into this entry.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) coalesced: u32,
    /// Marked when the person writes so already-waiting background items run after their turn.
    #[serde(skip)]
    pub(super) after_turn: bool,
}

/// Whether every one of `queued` came from the person, so what they say is the person's words.
pub(super) fn by_person<'a>(queued: impl IntoIterator<Item = &'a Queued>) -> bool {
    let person = Sender::Person.id();
    queued
        .into_iter()
        .all(|queued| (queued.origin.as_ref()).is_some_and(|origin| origin.from == person))
}

/// Whether anyone waits on one of `queued`: the person's words or something they just did, or an
/// answer the agent asked for. Those are read soon after a turn, and never wait for the person.
pub(super) fn awaited<'a>(queued: impl IntoIterator<Item = &'a Queued>) -> bool {
    let person = Sender::Person.id();
    queued.into_iter().any(|queued| {
        queued.origin.as_ref().is_none_or(|origin| {
            origin.awaited || origin.from == person || origin.kind == MessageKind::Answer
        })
    })
}

/// Whether `from` is in charge of `agent_id`: the agent's lead, or its project's chief.
pub(super) fn in_charge(core: &Core, from: &str, agent_id: &str) -> bool {
    from != agent_id
        && (core
            .names()
            .get(agent_id)
            .and_then(|named| named.parent)
            .as_deref()
            == Some(from)
            || crate::server::chief::chief_over(core, agent_id).as_deref() == Some(from))
}

/// Whether `queued` should wake an idle agent after the short settle delay instead of the
/// 30-second automatic coalescing window.
pub(super) fn prompt_wake<'a>(
    core: &Core,
    agent_id: &str,
    queued: impl IntoIterator<Item = &'a Queued>,
) -> bool {
    let person = Sender::Person.id();
    queued.into_iter().any(|queued| {
        queued.origin.as_ref().is_none_or(|origin| {
            origin.awaited
                || origin.prompt_wake
                || origin.from == person
                || origin.kind == MessageKind::Answer
                || origin.kind == MessageKind::Question
                || origin.kind == MessageKind::Report
                || crate::server::now::asks::person_waits_on(core, &origin.from)
                || in_charge(core, &origin.from, agent_id)
        })
    })
}

pub(super) fn settle_ms<'a>(
    core: &Core,
    agent_id: &str,
    queued: impl IntoIterator<Item = &'a Queued>,
) -> u64 {
    match prompt_wake(core, agent_id, queued) {
        true => SETTLE_MS,
        false => AUTO_SETTLE_MS,
    }
}

impl Queued {
    pub(super) fn is_calm(&self) -> bool {
        (self.origin.as_ref()).is_some_and(|origin| origin.calm.is_some())
    }

    /// Whether this message may steer an active turn or block a fresh message from handing now.
    pub(super) fn is_urgent(&self) -> bool {
        !self.is_calm() && !self.after_turn
    }
}

pub(super) struct Sent {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) kind: MessageKind,
    pub(super) digest: u64,
    pub(super) at: u64,
}

/// A message held because its sender and the agent it is for keep messaging
/// each other and nothing else.
pub(super) struct Held {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) queued: Queued,
    pub(super) at: u64,
}

/// Two agents whose messages to each other are held, from when.
pub(crate) struct Loop {
    pub agents: (String, String),
    pub since: u64,
}

/// Messages typed into a terminal agent's prompt that it has not yet been
/// seen to take.
pub(super) struct Pasted {
    pub(super) texts: Vec<Queued>,
    /// When Enter was sent, once it was, by the core's uptime as the terminal's output is timed.
    pub(super) entered_at: Option<u64>,
}

pub(super) struct RemoteReport {
    pub(super) lead: String,
    pub(super) steered: bool,
    pub(super) at: u64,
}

#[derive(Clone, Debug)]
pub(super) struct ConsultHop {
    pub(super) depth: u8,
    pub(super) at: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct WakeFailure {
    pub(super) at: u64,
    pub(super) attempts: u32,
    pub(super) fatal: bool,
    pub(super) throttled: bool,
    pub(super) lead_notified: bool,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) waiting: HashMap<String, Vec<Queued>>,
    pub(super) sent: VecDeque<Sent>,
    pub(super) delivering: HashSet<String>,
    pub(super) wake_failed: HashMap<String, WakeFailure>,
    pub(super) pasted: HashMap<String, Pasted>,
    /// How many pastes in a row each terminal agent did not take.
    pub(super) missed_pastes: HashMap<String, u8>,
    /// When each agent last did something besides messaging other agents,
    /// within the pair window.
    pub(super) worked: HashMap<String, u64>,
    pub(super) held: Vec<Held>,
    /// Brief grace deadline after the person writes so their prompt starts ahead of deferred items.
    pub(super) prompt_until: HashMap<String, u64>,
    /// Backoff deadline after `Pending::Chat` delivery was refused while idle, preventing a 0-ms
    /// retry spin if a chat temporarily refuses letters (e.g. during compaction/edit).
    pub(super) refused_until: HashMap<String, u64>,
    /// When each agent last reported, and to whom.
    pub(super) reported: HashMap<String, (String, u64)>,
    /// The agents whose chats show messages waiting for them.
    pub(super) shown: HashSet<String>,
    /// The agents whose running turn (`turn_seq`) genuinely refused mid-turn steering or
    /// returned a letter unread, so it is not offered to that turn again.
    pub(super) unsteered: HashMap<String, u64>,
    /// What each agent's turn at work was handed and is not yet known to have read, a batch
    /// for each message it went as.
    pub(super) offered: HashMap<String, Vec<Vec<Queued>>>,
    /// What each agent's last turn was handed, once that turn stopped. A stopped turn can say
    /// what it left unread only after it is seen to have stopped.
    pub(super) offered_last: HashMap<String, Vec<Vec<Queued>>>,
    /// Until when each worker's report of the turn it just ended may still be on its way.
    pub(super) reporting: HashMap<String, u64>,
    /// Workers here whose non-calm report went to a lead on a linked host that has not yet
    /// finished reading it.
    pub(super) remote_unread: HashMap<String, RemoteReport>,
    /// Active inbound cross-project consult hop depth per agent, cleared on person intervention.
    pub(super) consult_hops: HashMap<String, ConsultHop>,
    /// Active completion barriers keyed by `lead_id::group_id`, persisted in `agent-mailbox.json`.
    pub(super) group_barriers: HashMap<String, super::group::GroupBarrier>,
    /// Monotonic generation counter for `group_barriers` so stale batch slots cannot touch retries.
    pub(super) next_group_generation: u64,
}

impl State {
    /// Whether `from` and `to` have messaged each other, both ways, enough
    /// times since either last did other work to count as a loop.
    pub(super) fn looping(&self, from: &str, to: &str) -> bool {
        let since = [from, to]
            .iter()
            .filter_map(|agent| self.worked.get(*agent))
            .max()
            .copied()
            .unwrap_or(0);
        let exchanged: Vec<&Sent> = self
            .sent
            .iter()
            .filter(|sent| {
                sent.at > since
                    && sent.kind != MessageKind::Question
                    && ((sent.from == from && sent.to == to)
                        || (sent.from == to && sent.to == from))
            })
            .collect();
        exchanged.len() >= LOOP_MESSAGES && exchanged.iter().any(|sent| sent.from == to)
    }
}

impl State {
    /// Takes back the batch the agent's turn was handed as `text`, when it was one.
    pub(super) fn take_offered(&mut self, agent_id: &str, text: &str) -> Option<Vec<Queued>> {
        [&mut self.offered, &mut self.offered_last]
            .into_iter()
            .find_map(|offered| {
                let batches = offered.get_mut(agent_id)?;
                let at = batches.iter().position(|batch| joined(batch) == text)?;
                let batch = batches.remove(at);
                if batches.is_empty() {
                    offered.remove(agent_id);
                }
                Some(batch)
            })
    }

    /// What is kept: a paste not yet taken waits ahead of the rest.
    pub(super) fn record(&self) -> MailboxRecord {
        let mut waiting = self.waiting.clone();
        for (agent_id, pasted) in &self.pasted {
            let queued = waiting.entry(agent_id.clone()).or_default();
            let mut texts = pasted.texts.clone();
            texts.append(queued);
            *queued = texts;
        }
        let group_barriers = self
            .group_barriers
            .iter()
            .filter(|(_, barrier)| !barrier.disarmed && !barrier.members.is_empty())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        MailboxRecord {
            waiting,
            group_barriers,
        }
    }
}

pub(crate) struct Mailbox {
    pub(super) state: Mutex<State>,
    pub(super) kept: Kept,
    pub(crate) log: MessageLog,
    pub(crate) asks: crate::server::ask_aside::Asks,
    /// Hands waiting messages on, when an agent comes free.
    pub(crate) wake: Wake,
}

pub(super) enum Admitted {
    Yes,
    Repeat {
        seconds_ago: u64,
    },
    /// It is held, as one of a loop between two agents.
    Held,
}

impl Mailbox {
    /// Takes up the messages left waiting for agents `known` says still
    /// exist.
    pub(crate) fn new(data_dir: Option<&Path>, known: impl Fn(&str) -> bool) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let mut record: MailboxRecord = kept.load();
        record.waiting.retain(|agent_id, _| known(agent_id));
        record.group_barriers.retain(|_, barrier| {
            !barrier.disarmed && !barrier.members.is_empty() && known(&barrier.lead_id)
        });
        for barrier in record.group_barriers.values_mut() {
            for member in &mut barrier.members {
                if matches!(member.status, super::group::GroupMemberStatus::Active)
                    && !known(&member.agent_id)
                {
                    member.status = super::group::GroupMemberStatus::Closed;
                }
            }
        }
        let next_group_generation = record
            .group_barriers
            .values()
            .map(|barrier| barrier.generation)
            .max()
            .unwrap_or(0);
        Self {
            state: Mutex::new(State {
                waiting: record.waiting,
                group_barriers: record.group_barriers,
                next_group_generation,
                ..State::default()
            }),
            kept,
            log: MessageLog::new(data_dir),
            asks: crate::server::ask_aside::Asks::new(data_dir),
            wake: Wake::default(),
        }
    }

    /// Changes the messages waiting, and keeps what they are now.
    pub(super) fn change<R>(&self, change: impl FnOnce(&mut State) -> R) -> R {
        let mut state = self.state.locked();
        let changed = change(&mut state);
        state.waiting.retain(|_, waiting| !waiting.is_empty());
        self.kept.save_soon(&state.record());
        drop(state);
        self.wake.now();
        changed
    }

    pub(crate) fn flush(&self) {
        self.kept.flush();
    }

    pub(super) fn admit(
        &self,
        letter: &Letter,
        to: &str,
        to_name: &str,
    ) -> Result<Admitted, String> {
        let mut state = self.state.locked();
        let now = letter.at;
        state
            .sent
            .retain(|sent| now.saturating_sub(sent.at) < PAIR_WINDOW_MS);
        let digest = digest(&wrapped(letter));
        let pair: Vec<&Sent> = state
            .sent
            .iter()
            .filter(|sent| sent.from == letter.from_id && sent.to == to)
            .collect();
        let repeat = pair
            .iter()
            .rev()
            .find(|sent| sent.digest == digest && now.saturating_sub(sent.at) < REPEAT_WINDOW_MS);
        // Answers, reports and questions each stand for an event of their own,
        // however alike they read, and so do a board note, a trigger's firing
        // and Sikemux's word of what the person allowed.
        if let Some(repeat) = repeat.filter(|_| {
            letter.kind == MessageKind::Message && !letter.by_sikemux() && !letter.awaited
        }) {
            return Ok(Admitted::Repeat {
                seconds_ago: now.saturating_sub(repeat.at) / 1000,
            });
        }
        if letter.kind == MessageKind::Message && state.looping(&letter.from_id, to) {
            return Ok(Admitted::Held);
        }
        let report = letter.kind == MessageKind::Report;
        let coalesces_waiting = letter.coalesce.as_deref().is_some_and(|key| {
            state.waiting.get(to).is_some_and(|waiting| {
                waiting
                    .iter()
                    .any(|queued| queued.coalesce.as_deref() == Some(key))
            })
        });
        if pair.len() >= PAIR_LIMIT && !report && !coalesces_waiting {
            return Err(format!(
                "You have sent {to_name} {PAIR_LIMIT} messages in the last {} minutes, so Sikemux holds the rest; two agents must not keep each other busy without end. Wait, or ask the person.",
                PAIR_WINDOW_MS / 60_000
            ));
        }
        if !report && !coalesces_waiting && state.waiting.get(to).map_or(0, Vec::len) >= MAX_WAITING
        {
            return Err(format!(
                "{to_name} already has {MAX_WAITING} messages waiting for its turn to end; send more once it has read them"
            ));
        }
        Ok(Admitted::Yes)
    }

    pub(super) fn note_sent(&self, letter: &Letter, to: &str) {
        let mut state = self.state.locked();
        state.sent.push_back(Sent {
            from: letter.from_id.clone(),
            to: to.to_owned(),
            kind: letter.kind,
            digest: digest(&wrapped(letter)),
            at: letter.at,
        });
        if let Some(depth) = letter.consult_hop {
            let now = letter.at;
            state
                .consult_hops
                .retain(|_, hop| now.saturating_sub(hop.at) < CONSULT_HOP_WINDOW_MS);
            state
                .consult_hops
                .insert(to.to_owned(), ConsultHop { depth, at: now });
        }
    }

    pub(super) fn next_consult_hop(
        &self,
        from: &str,
        to_name: &str,
        now: u64,
    ) -> Result<u8, String> {
        let mut state = self.state.locked();
        state
            .consult_hops
            .retain(|_, hop| now.saturating_sub(hop.at) < CONSULT_HOP_WINDOW_MS);
        let current = state.consult_hops.get(from).map_or(0, |hop| hop.depth);
        let next = current.saturating_add(1);
        if next > MAX_CONSULT_HOPS {
            return Err(format!(
                "Cross-project consult limit ({MAX_CONSULT_HOPS} hops) reached with {to_name}: stop bouncing and proceed with your own work, use read-only {}, or wait for the person.",
                sikemux_base::cli::tool_hints::WORKER_READ_ASIDE,
            ));
        }
        Ok(next)
    }

    pub(super) fn clear_consult_hop(&self, agent_id: &str) {
        self.state.locked().consult_hops.remove(agent_id);
    }

    /// Holds a message of a loop, keeping the newest few each pair sent.
    /// Answers those it no longer keeps.
    pub(super) fn hold(&self, from: &str, to: &str, queued: Queued) -> Vec<Queued> {
        let mut state = self.state.locked();
        let pair = |held: &Held| {
            (held.from == from && held.to == to) || (held.from == to && held.to == from)
        };
        let mut dropped = Vec::new();
        while state.held.iter().filter(|held| pair(held)).count() >= MAX_HELD {
            if let Some(oldest) = state.held.iter().position(&pair) {
                dropped.push(state.held.remove(oldest).queued);
            }
        }
        state.held.push(Held {
            from: from.to_owned(),
            to: to.to_owned(),
            queued,
            at: epoch_ms(),
        });
        dropped
    }

    pub(crate) fn loops(&self) -> Vec<Loop> {
        let state = self.state.locked();
        let mut loops: Vec<Loop> = Vec::new();
        for held in &state.held {
            let known = loops.iter().any(|known| {
                let (a, b) = &known.agents;
                (*a == held.from && *b == held.to) || (*a == held.to && *b == held.from)
            });
            if !known {
                loops.push(Loop {
                    agents: (held.from.clone(), held.to.clone()),
                    since: held.at,
                });
            }
        }
        loops
    }

    /// How long the agent rests after a turn before what waits for it goes.
    pub(super) fn rest_for(&self, core: &Core, agent_id: &str) -> u64 {
        let waiting = self.state.locked().waiting.get(agent_id).cloned();
        waiting
            .as_deref()
            .map_or(SETTLE_MS, |waiting| settle_ms(core, agent_id, waiting))
    }

    pub(super) fn prompt_until(&self, agent_id: &str) -> Option<u64> {
        let now = epoch_ms();
        self.state
            .locked()
            .prompt_until
            .get(agent_id)
            .copied()
            .filter(|until| *until > now)
    }

    pub(crate) fn has_waiting(&self, agent_id: &str) -> bool {
        self.state.locked().waiting.contains_key(agent_id)
    }

    /// Whether mail waits for the agent, is being delivered to it, or its turn report is on the way.
    pub(crate) fn has_pending(&self, agent_id: &str) -> bool {
        let now = epoch_ms();
        let state = self.state.locked();
        state.waiting.contains_key(agent_id)
            || state.delivering.contains(agent_id)
            || state
                .reporting
                .get(agent_id)
                .is_some_and(|until| *until > now)
    }

    /// Whether a report from `worker` still waits for its lead to read. A mid-turn calm report
    /// held until the worker itself finishes does not count once idle.
    pub(crate) fn report_unread(&self, worker: &str) -> bool {
        let now = epoch_ms();
        let state = self.state.locked();
        let on_its_way = state.reporting.get(worker);
        if on_its_way.is_some_and(|until| *until > now) {
            return true;
        }
        if state
            .remote_unread
            .get(worker)
            .is_some_and(|report| now.saturating_sub(report.at) < REMOTE_UNREAD_MAX_MS)
        {
            return true;
        }
        let offered = state.offered.values().flatten().flatten();
        state
            .waiting
            .values()
            .flatten()
            .chain(offered)
            .any(|queued| {
                queued.origin.as_ref().is_some_and(|origin| {
                    origin.kind == MessageKind::Report
                        && origin.from == worker
                        && !matches!(origin.calm, Some(CalmWait::UntilWorkerIdle { .. }))
                })
            })
    }

    pub(crate) fn note_remote_unread(&self, worker: &str, lead: &str, steered: bool) -> u64 {
        let now = epoch_ms();
        let mut state = self.state.locked();
        state
            .remote_unread
            .retain(|_, report| now.saturating_sub(report.at) < REMOTE_UNREAD_MAX_MS);
        state.remote_unread.insert(
            worker.to_owned(),
            RemoteReport {
                lead: lead.to_owned(),
                steered,
                at: now,
            },
        );
        now.saturating_add(REMOTE_UNREAD_MAX_MS)
    }

    pub(crate) fn clear_remote_unread(&self, worker: &str) {
        self.state.locked().remote_unread.remove(worker);
    }

    pub(crate) fn remote_lead_working(&self, lead: &str) {
        let mut state = self.state.locked();
        for report in state.remote_unread.values_mut() {
            if report.lead == lead {
                report.steered = true;
            }
        }
    }

    pub(crate) fn remote_lead_ended(&self, lead: &str) -> bool {
        let mut state = self.state.locked();
        let before = state.remote_unread.len();
        state
            .remote_unread
            .retain(|_, report| !(report.lead == lead && report.steered));
        state.remote_unread.len() != before
    }

    pub(crate) fn remote_lead_gone(&self, lead: &str) -> bool {
        let mut state = self.state.locked();
        let before = state.remote_unread.len();
        state.remote_unread.retain(|_, report| report.lead != lead);
        state.remote_unread.len() != before
    }

    /// The worker's turn just ended, and its report may follow. Answers until when it is
    /// taken to be on its way.
    pub(crate) fn report_due(&self, worker: &str) -> u64 {
        let now = epoch_ms();
        let until = now.saturating_add(REPORT_DUE_MS);
        let mut state = self.state.locked();
        state.reporting.retain(|_, until| *until > now);
        state.reporting.insert(worker.to_owned(), until);
        until
    }

    /// The worker's report is being written, until [`Self::report_over`].
    pub(crate) fn report_begins(&self, worker: &str) {
        let mut state = self.state.locked();
        state.reporting.insert(worker.to_owned(), u64::MAX);
    }

    /// The worker's report waits for its lead, or none is coming.
    pub(crate) fn report_over(&self, worker: &str) {
        if self.state.locked().reporting.remove(worker).is_some() {
            self.wake.now();
        }
    }

    /// Until when `worker`'s report of its just-ended turn is still on its way, if it is.
    pub(super) fn reporting_until(&self, worker: &str) -> Option<u64> {
        let now = epoch_ms();
        self.state
            .locked()
            .reporting
            .get(worker)
            .copied()
            .filter(|until| *until > now)
    }

    /// Workers whose turn report is currently on its way, with their deadlines.
    pub(super) fn reporting_entries(&self) -> Vec<(String, u64)> {
        let state = self.state.locked();
        if state.reporting.is_empty() {
            return Vec::new();
        }
        let now = epoch_ms();
        state
            .reporting
            .iter()
            .filter(|(_, until)| **until > now)
            .map(|(worker, until)| (worker.clone(), *until))
            .collect()
    }

    /// Leaves a report from `worker` waiting for `lead`, as one sent while the lead is mid-turn.
    #[cfg(test)]
    pub(crate) fn hold_report(&self, worker: &str, lead: &str, text: &str) {
        self.wait(
            lead,
            Queued {
                text: text.to_owned(),
                origin: Some(Origin {
                    from: worker.to_owned(),
                    kind: MessageKind::Report,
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
            },
        );
    }

    /// Whether a message the person wrote directly waits for the agent (not an answer to an ask).
    pub(crate) fn person_waiting(&self, agent_id: &str) -> bool {
        let person = Sender::Person.id();
        let state = self.state.locked();
        (state.waiting.get(agent_id)).is_some_and(|waiting| {
            waiting.iter().any(|queued| {
                queued.origin.as_ref().is_some_and(|origin| {
                    origin.from == person && origin.kind != MessageKind::Answer
                })
            })
        })
    }

    /// Whether something besides calm reports or post-turn deferred items waits for the agent.
    pub(super) fn has_urgent_waiting(&self, agent_id: &str) -> bool {
        let state = self.state.locked();
        (state.waiting.get(agent_id)).is_some_and(|waiting| waiting.iter().any(Queued::is_urgent))
    }

    /// Whether a non-calm worker report (such as a failure, crash, or auth error) waits for the
    /// agent, which must wake even a stopped or asleep lead immediately.
    pub(super) fn has_urgent_report(&self, agent_id: &str) -> bool {
        let state = self.state.locked();
        (state.waiting.get(agent_id)).is_some_and(|waiting| {
            waiting.iter().any(|queued| {
                queued.origin.as_ref().is_some_and(|origin| {
                    origin.kind == MessageKind::Report && origin.calm.is_none()
                })
            })
        })
    }

    /// Whether a trigger delivery waits for the agent, which may wake an asleep chat even when
    /// no desktop window is open.
    pub(super) fn has_trigger(&self, agent_id: &str) -> bool {
        let trigger = Sender::Trigger.id();
        let state = self.state.locked();
        (state.waiting.get(agent_id)).is_some_and(|waiting| {
            waiting.iter().any(|queued| {
                queued
                    .origin
                    .as_ref()
                    .is_some_and(|origin| origin.from == trigger)
            })
        })
    }

    /// Whether any asleep agent is waiting to retry a wake that failed due to spawn throttling.
    pub(crate) fn has_throttled_wake_failed(&self) -> bool {
        self.state
            .locked()
            .wake_failed
            .values()
            .any(|failure| !failure.fatal && failure.throttled)
    }

    /// When the calm reports that are all that waits for the agent may start a turn: the soonest
    /// any of them is due.
    pub(super) fn calm_until(&self, agent_id: &str) -> Option<u64> {
        let state = self.state.locked();
        let waiting = state.waiting.get(agent_id)?;
        let first = (waiting.iter())
            .map(|queued| queued.origin.as_ref().and_then(|origin| origin.calm))
            .collect::<Option<Vec<CalmWait>>>()?
            .into_iter()
            .map(CalmWait::due_at)
            .min()?;
        Some(first)
    }

    pub(super) fn has_calm_waiting_on_worker(&self, agent_id: &str) -> bool {
        let state = self.state.locked();
        state.waiting.get(agent_id).is_some_and(|waiting| {
            waiting.iter().any(|queued| {
                matches!(
                    queued.origin.as_ref().and_then(|origin| origin.calm),
                    Some(CalmWait::UntilWorkerIdle { .. })
                )
            })
        })
    }

    pub(super) fn calm_waiting_senders(&self, agent_id: &str) -> Vec<String> {
        let state = self.state.locked();
        let Some(waiting) = state.waiting.get(agent_id) else {
            return Vec::new();
        };
        waiting
            .iter()
            .filter_map(|queued| {
                let origin = queued.origin.as_ref()?;
                matches!(origin.calm, Some(CalmWait::UntilWorkerIdle { .. }))
                    .then(|| origin.from.clone())
            })
            .collect()
    }

    pub(super) fn promote_calm_waiting_for(&self, agent_id: &str, senders: &[String], now: u64) {
        if senders.is_empty() {
            return;
        }
        self.change(|state| {
            let Some(waiting) = state.waiting.get_mut(agent_id) else {
                return;
            };
            for queued in waiting.iter_mut() {
                if let Some(origin) = queued.origin.as_mut() {
                    if matches!(origin.calm, Some(CalmWait::UntilWorkerIdle { .. }))
                        && senders.iter().any(|sender| sender == &origin.from)
                    {
                        origin.calm = Some(CalmWait::At { at: now });
                    }
                }
            }
        });
    }

    /// Takes the calm reports waiting for the agent, leaving the rest.
    pub(super) fn take_calm(&self, agent_id: &str) -> Vec<Queued> {
        if !self.has_waiting(agent_id) {
            return Vec::new();
        }
        self.change(|state| {
            let Some(waiting) = state.waiting.get_mut(agent_id) else {
                return Vec::new();
            };
            let (calm, rest) = std::mem::take(waiting)
                .into_iter()
                .partition(Queued::is_calm);
            *waiting = rest;
            calm
        })
    }

    /// Takes what waits for the agent besides calm reports and post-turn deferred items, which
    /// wait for the next turn, to hand to its turn at work. It counts as unread until that turn
    /// is over.
    pub(super) fn take_for_turn(&self, agent_id: &str) -> Vec<Queued> {
        if !self.has_urgent_waiting(agent_id) {
            return Vec::new();
        }
        self.change(|state| {
            let Some(waiting) = state.waiting.get_mut(agent_id) else {
                return Vec::new();
            };
            let (urgent, deferred): (Vec<Queued>, Vec<Queued>) = std::mem::take(waiting)
                .into_iter()
                .partition(Queued::is_urgent);
            *waiting = deferred;
            let offered = state.offered.entry(agent_id.to_owned()).or_default();
            offered.push(urgent.clone());
            urgent
        })
    }

    pub(super) fn note_reported(&self, worker: &str, to: &str) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        state
            .reported
            .retain(|_, (_, at)| now.saturating_sub(*at) < REPORTED_MS);
        state
            .reported
            .insert(worker.to_owned(), (to.to_owned(), now));
    }

    pub(super) fn missed_pastes(&self, agent_id: &str) -> u8 {
        self.state
            .locked()
            .missed_pastes
            .get(agent_id)
            .copied()
            .unwrap_or_default()
    }

    /// Answers how many wait now, and the earlier calm reports from the same
    /// worker this one replaces, so a lead holds only each worker's newest calm line.
    /// A report of how a turn ended is never replaced: each is that turn's only word
    /// to the lead.
    pub(super) fn wait(&self, agent_id: &str, mut queued: Queued) -> (usize, Vec<Queued>) {
        self.change(|state| {
            let waiting = state.waiting.entry(agent_id.to_owned()).or_default();
            let mut superseded = Vec::new();
            if let Some(existing) = queued.coalesce.as_deref().and_then(|key| {
                waiting
                    .iter_mut()
                    .find(|existing| existing.coalesce.as_deref() == Some(key))
            }) {
                queued.coalesced = existing
                    .coalesced
                    .saturating_add(1)
                    .saturating_add(queued.coalesced);
                queued.delayed_since = existing.delayed_since.or(queued.delayed_since);
                queued.after_turn |= existing.after_turn;
                let replaced = std::mem::replace(existing, queued);
                superseded.push(replaced);
                return (waiting.len(), superseded);
            }
            if let Some(Origin {
                from,
                kind: MessageKind::Report,
                ..
            }) = &queued.origin
            {
                let (older, kept) = std::mem::take(waiting).into_iter().partition(|waiting| {
                    waiting.is_calm()
                        && waiting.origin.as_ref().is_some_and(|origin| {
                            origin.kind == MessageKind::Report && &origin.from == from
                        })
                });
                *waiting = kept;
                superseded = older;
            }
            waiting.push(queued);
            (waiting.len(), superseded)
        })
    }

    pub(super) fn take(&self, agent_id: &str) -> Vec<Queued> {
        if !self.has_waiting(agent_id) {
            return Vec::new();
        }
        self.change(|state| state.waiting.remove(agent_id).unwrap_or_default())
    }

    /// Keeps `texts` waiting ahead of any that arrived meanwhile.
    pub(super) fn put_back(&self, agent_id: &str, texts: Vec<Queued>) {
        self.change(|state| put_back(state, agent_id, texts));
    }

    /// A message the agent was handed but dropped unread waits for its next
    /// turn, ahead of the rest, as what it was when it is known. The turn that dropped it is
    /// not offered it again.
    pub(crate) fn returned(&self, agent_id: &str, text: String, turn_seq: Option<u64>) {
        self.change(|state| {
            if let Some(seq) = turn_seq {
                state.unsteered.insert(agent_id.to_owned(), seq);
            }
            let unread = state.take_offered(agent_id, &text).unwrap_or_else(|| {
                vec![Queued {
                    text,
                    origin: None,
                    mark: None,
                    paths: Vec::new(),
                    coalesce: None,
                    delayed_since: None,
                    coalesced: 0,
                    after_turn: false,
                }]
            });
            put_back(state, agent_id, unread);
        });
    }

    /// A turn actually began in the backend: drop any pre-turn transient retry backoff and wake
    /// the mailbox so urgent waiting messages steer right away.
    pub(crate) fn turn_started(&self, agent_id: &str) {
        let wake = {
            let mut state = self.state.locked();
            state.prompt_until.remove(agent_id);
            let cleared = state.refused_until.remove(agent_id).is_some();
            let has_urgent = state
                .waiting
                .get(agent_id)
                .is_some_and(|waiting| waiting.iter().any(Queued::is_urgent));
            cleared || has_urgent
        };
        if wake {
            self.wake.now();
        }
    }

    /// The agent's turn finished: clear turn-scoped refusal/backoff state, and clear `after_turn`
    /// unless an unexpired `prompt_until` is actively shielding a queued person prompt for the
    /// next turn (Decision #1083).
    pub(crate) fn turn_ended(&self, agent_id: &str) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        state.unsteered.remove(agent_id);
        state.refused_until.remove(agent_id);
        let shielding_next_prompt = state
            .prompt_until
            .get(agent_id)
            .is_some_and(|until| *until > now);
        if !shielding_next_prompt {
            state.prompt_until.remove(agent_id);
            if let Some(waiting) = state.waiting.get_mut(agent_id) {
                for queued in waiting.iter_mut() {
                    queued.after_turn = false;
                }
            }
        }
    }

    /// The task an agent in a terminal starts on waits for its CLI to take a prompt.
    pub(crate) fn task_waits(&self, agent_id: &str, text: String) {
        self.put_back(
            agent_id,
            vec![Queued {
                text,
                origin: None,
                mark: Some(TASK.to_owned()),
                paths: Vec::new(),
                coalesce: None,
                delayed_since: None,
                coalesced: 0,
                after_turn: false,
            }],
        );
    }
}

pub(super) fn put_back(state: &mut State, agent_id: &str, mut texts: Vec<Queued>) {
    let waiting = state.waiting.entry(agent_id.to_owned()).or_default();
    texts.append(waiting);
    *waiting = texts;
}
