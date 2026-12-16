//! What the Work surface draws, projected from what the core already sends a project: its tasks,
//! its calls and its batons. Every Work lands in one of five states, whatever kind of work it
//! is; groups and stages are only words the work carries, never a list the app knows.
//! The core's own Work projection replaces [`project`] once it ships; the shapes stay.

use std::collections::HashSet;

use sikemux_calls::baton::BatonPacket;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::task_list::{ProjectTasks, TaskFact, TaskOf, TaskRow, TaskSection};
use sikemux_view::workspace::PullChecks;

/// Where a Work stands, the only states the surface knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WorkState {
    NeedsYou,
    Running,
    BlockedExternal,
    WithOthers,
    Done,
}

/// Whether saying yes changes something outside: the one gate the surface draws on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrustTier {
    Internal,
    Production,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WorkKey {
    Call(String),
    Task(u64),
}

/// Who held a Work, as the surface names them: never an agent's name or harness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    You,
    Person(String),
    Agents,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BatonHop {
    pub who: Holder,
    pub at: u64,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub picked: bool,
}

/// An artifact the Work made or points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    pub page: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkItem {
    pub key: WorkKey,
    pub title: String,
    pub state: WorkState,
    pub trust: TrustTier,
    /// When it last changed hands, Unix ms.
    pub since: u64,
    /// One or two lines of why it is here, for the card and the memo's summary.
    pub context: Option<String>,
    /// The question put to the person, while one waits.
    pub ask: Option<String>,
    /// What a row says after the title.
    pub line: String,
    pub requester: Holder,
    /// The org's own words for where the Work sits, when it has any.
    pub group: Option<String>,
    pub stage: Option<String>,
    pub choices: Vec<Choice>,
    /// What the asker checked, folded under the card.
    pub proof: Vec<String>,
    /// What runs outside on a yes.
    pub runs: Option<String>,
    pub outputs: Vec<Output>,
    pub trail: Vec<BatonHop>,
    /// The agent to steer it through, when one holds it.
    pub agent: Option<String>,
    pub snoozed_until: Option<u64>,
}

impl WorkItem {
    pub(crate) fn holder(&self) -> Option<&Holder> {
        self.trail.last().map(|hop| &hop.who)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct QuietRadarCounts {
    pub running: usize,
    pub blocked: usize,
    pub with_others: usize,
    pub done_today: usize,
}

impl QuietRadarCounts {
    pub(crate) fn of(&self, state: WorkState) -> usize {
        match state {
            WorkState::Running => self.running,
            WorkState::BlockedExternal => self.blocked,
            WorkState::WithOthers => self.with_others,
            WorkState::Done => self.done_today,
            WorkState::NeedsYou => 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkBoard {
    /// Production gates first, then the oldest wait.
    pub needs_you: Vec<WorkItem>,
    pub snoozed: Vec<WorkItem>,
    /// Everything moving or finished today, newest first.
    pub radar: Vec<WorkItem>,
    pub counts: QuietRadarCounts,
}

impl WorkBoard {
    pub(crate) fn find(&self, key: &WorkKey) -> Option<&WorkItem> {
        (self.needs_you.iter())
            .chain(&self.snoozed)
            .chain(&self.radar)
            .find(|item| &item.key == key)
    }

    pub(crate) fn in_state(&self, state: WorkState) -> impl Iterator<Item = &WorkItem> {
        self.radar.iter().filter(move |item| item.state == state)
    }
}

/// What the projection reads: the project's calls only, those the person just answered left out.
pub(crate) struct Sources<'a> {
    pub tasks: Option<&'a ProjectTasks>,
    pub calls: Vec<&'a PersonCall>,
    pub batons: &'a [BatonPacket],
    /// Where today starts on the person's clock, Unix ms.
    pub today: u64,
    /// The line a task row says about itself.
    pub fact: &'a dyn Fn(&TaskRow) -> String,
}

pub(crate) fn project(from: Sources) -> WorkBoard {
    let mut board = WorkBoard::default();
    let mut seen: HashSet<WorkKey> = HashSet::new();
    for call in &from.calls {
        let Some(item) = of_call(call, from.today) else {
            continue;
        };
        seen.insert(item.key.clone());
        place(&mut board, item);
    }
    if let Some(list) = from.tasks {
        for row in &list.rows {
            if let Some(item) = of_task(row, None, &from) {
                if seen.insert(item.key.clone()) {
                    place(&mut board, item);
                }
            }
        }
        for task in (list.teammates.iter()).filter(|task| task.row.section != TaskSection::ForYou) {
            if let Some(item) = of_task(&task.row, Some(&task.person.name), &from) {
                if seen.insert(item.key.clone()) {
                    place(&mut board, item);
                }
            }
        }
    }
    board.needs_you.sort_by(|one, other| {
        (other.trust == TrustTier::Production)
            .cmp(&(one.trust == TrustTier::Production))
            .then(one.since.cmp(&other.since))
    });
    board
        .snoozed
        .sort_by_key(|item| item.snoozed_until.unwrap_or(u64::MAX));
    board.radar.sort_by_key(|one| std::cmp::Reverse(one.since));
    board
}

fn place(board: &mut WorkBoard, item: WorkItem) {
    let counts = &mut board.counts;
    match item.state {
        WorkState::NeedsYou if item.snoozed_until.is_some() => return board.snoozed.push(item),
        WorkState::NeedsYou => return board.needs_you.push(item),
        WorkState::Running => counts.running += 1,
        WorkState::BlockedExternal => counts.blocked += 1,
        WorkState::WithOthers => counts.with_others += 1,
        WorkState::Done => counts.done_today += 1,
    }
    board.radar.push(item);
}

fn requester_of(call: &PersonCall) -> Holder {
    match &call.from_person {
        Some(person) => Holder::Person(person.name.clone()),
        None => Holder::Agents,
    }
}

fn of_call(call: &PersonCall, today: u64) -> Option<WorkItem> {
    let requester = requester_of(call);
    let mut trail = vec![
        BatonHop {
            who: requester.clone(),
            at: call.raised_at,
            note: call.context.clone(),
        },
        BatonHop {
            who: Holder::You,
            at: call.raised_at,
            note: None,
        },
    ];
    let (state, since, line) = match call.state {
        CallState::Open => match &call.forwarded {
            Some(forwarded) => {
                trail.push(BatonHop {
                    who: Holder::Person(forwarded.to.name.clone()),
                    at: forwarded.at,
                    note: forwarded.note.clone(),
                });
                let line = t!("Waiting on {name}", name = forwarded.to.name);
                (WorkState::WithOthers, forwarded.at, line)
            }
            None => (WorkState::NeedsYou, call.raised_at, call.question.clone()),
        },
        _ => {
            let at = crate::calls::settled_at(call);
            if at < today {
                return None;
            }
            (WorkState::Done, at, answer_words(call))
        }
    };
    let context = (call.context.clone())
        .or_else(|| (call.headline != call.name()).then(|| call.headline.clone()))
        .filter(|words| !words.trim().is_empty());
    let mut proof: Vec<String> = (call.evidence.iter())
        .map(|evidence| evidence.what.clone())
        .collect();
    proof.extend((call.assumption.iter()).map(|assumed| t!("Assumes {what}", what = assumed)));
    proof.extend((call.against.iter()).map(|against| t!("Against: {what}", what = against)));
    Some(WorkItem {
        key: WorkKey::Call(call.id.clone()),
        title: call.name().to_owned(),
        state,
        trust: match call.action {
            Some(_) => TrustTier::Production,
            None => TrustTier::Internal,
        },
        since,
        context,
        ask: (state == WorkState::NeedsYou).then(|| call.question.clone()),
        line,
        requester,
        group: None,
        stage: None,
        choices: (call.options.iter())
            .map(|option| Choice {
                id: option.id.clone(),
                label: crate::calls::short_option_label(option),
                detail: option.detail.clone(),
                picked: call.pick.as_deref() == Some(option.id.as_str()),
            })
            .collect(),
        proof,
        runs: call.action.clone(),
        outputs: (call.pages())
            .map(|page| Output {
                page: page.id.clone(),
                title: page.title.clone(),
            })
            .collect(),
        trail,
        agent: Some(call.asker.agent_id.clone()),
        snoozed_until: call.snoozed_until.filter(|_| call.snoozed()),
    })
}

fn answer_words(call: &PersonCall) -> String {
    let Some(answer) = &call.answer else {
        return t!("Settled").to_owned();
    };
    let chosen = (answer.option.as_deref())
        .and_then(|id| call.options.iter().find(|option| option.id == id))
        .map(crate::calls::short_option_label);
    match (chosen, &answer.words) {
        (Some(label), _) => t!("You chose {label}", label = label),
        (None, Some(words)) => words.clone(),
        (None, None) => t!("Answered").to_owned(),
    }
}

/// Whether a task waits on something outside the org: today, only checks still running.
fn waits_outside(fact: Option<&TaskFact>) -> bool {
    matches!(
        fact,
        Some(
            TaskFact::Pull {
                checks: Some(PullChecks::Pending),
                ..
            } | TaskFact::Landed {
                checks: Some(PullChecks::Pending),
                ..
            } | TaskFact::Commits {
                checks: Some(PullChecks::Pending),
                ..
            }
        )
    )
}

fn of_task(row: &TaskRow, teammate: Option<&String>, from: &Sources) -> Option<WorkItem> {
    let TaskOf::Task { id } = row.of else {
        return None;
    };
    let state = match row.section {
        TaskSection::Dropped => return None,
        TaskSection::ForYou => WorkState::NeedsYou,
        TaskSection::Finished | TaskSection::Verified | TaskSection::Opened => {
            if row.since < from.today {
                return None;
            }
            WorkState::Done
        }
        _ if teammate.is_some() => WorkState::WithOthers,
        _ if waits_outside(row.fact.as_ref()) => WorkState::BlockedExternal,
        TaskSection::Moving | TaskSection::Queued => WorkState::Running,
    };
    let holder = match teammate {
        Some(name) => Holder::Person(name.clone()),
        None if state == WorkState::NeedsYou => Holder::You,
        None => Holder::Agents,
    };
    let mut trail = Vec::new();
    if row.asked {
        trail.push(BatonHop {
            who: Holder::You,
            at: row.since,
            note: None,
        });
    }
    if let Some(agent) = row.holder.as_ref().map(|holder| &holder.agent_id) {
        let mut batons: Vec<&BatonPacket> = (from.batons.iter())
            .filter(|baton| baton.source_agent_id.as_ref() == Some(agent))
            .collect();
        batons.sort_by_key(|baton| baton.created_at);
        trail.extend(batons.into_iter().map(|baton| BatonHop {
            who: Holder::Agents,
            at: baton.created_at,
            note: Some(baton.summary.clone()).filter(|summary| !summary.trim().is_empty()),
        }));
    }
    if trail.last().map(|hop| &hop.who) != Some(&holder) {
        trail.push(BatonHop {
            who: holder.clone(),
            at: row.since,
            note: None,
        });
    }
    let line = match (state, (from.fact)(row)) {
        (WorkState::BlockedExternal, _) => t!("Waiting on outside checks").to_owned(),
        (WorkState::Running, words) if words.is_empty() => match row.section {
            TaskSection::Queued => t!("Queued").to_owned(),
            _ => t!("Moving").to_owned(),
        },
        (_, words) => words,
    };
    Some(WorkItem {
        key: WorkKey::Task(id),
        title: row.title.clone(),
        state,
        trust: TrustTier::Internal,
        since: row.since,
        context: (row.dropped.as_ref()).map(|dropped| dropped.why.clone()),
        ask: None,
        line,
        requester: match row.asked {
            true => Holder::You,
            false => trail.first().map_or(Holder::Agents, |hop| hop.who.clone()),
        },
        group: None,
        stage: None,
        choices: Vec::new(),
        proof: (row.proof.iter())
            .map(|badge| badge.label.clone())
            .collect(),
        runs: None,
        outputs: Vec::new(),
        trail,
        agent: row.holder.as_ref().map(|holder| holder.agent_id.clone()),
        snoozed_until: None,
    })
}
