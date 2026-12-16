//! What the Work surface draws: the core's Work stream for the project (ADR 0010), joined with
//! the call each card answers so the card can say what is asked. States, trust, counts, hand-offs
//! and outside waits are the core's; this only shapes them for drawing.

use std::collections::HashSet;

use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::task_list::{ProjectTasks, TaskOf, TaskSection};
pub(crate) use sikemux_view::work::{ExternalBlocker, QuietRadarCounts, WorkState};
use sikemux_view::work::{WorkStreamItem, WorkStreamView, WorkTrustTier};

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
    /// The org's own words for the groups it passed between, when it has any.
    pub groups: Option<String>,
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
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkItem {
    /// The core's id for the Work.
    pub key: String,
    pub task: Option<u64>,
    /// The call it answers, while one is open.
    pub call: Option<String>,
    pub title: String,
    pub state: WorkState,
    pub production: bool,
    /// When it last moved, Unix ms.
    pub since: u64,
    /// The core's one line on where it stands.
    pub line: String,
    /// Why it is here, when the asker said more than the line.
    pub context: Option<String>,
    /// The question put to the person, while one waits.
    pub ask: Option<String>,
    pub requester: Holder,
    pub group: Option<String>,
    pub stage: Option<String>,
    pub choices: Vec<Choice>,
    /// What the asker checked, folded under the card.
    pub proof: Vec<String>,
    /// What runs outside on a yes.
    pub runs: Option<String>,
    pub outputs: Vec<Output>,
    pub trail: Vec<BatonHop>,
    pub blocker: Option<ExternalBlocker>,
    /// The agent to steer it through, when one holds it.
    pub agent: Option<String>,
    pub snoozed_until: Option<u64>,
    /// Why it was dropped, for a dropped task still undoable today.
    pub dropped: Option<String>,
}

impl WorkItem {
    pub(crate) fn holder(&self) -> Option<&Holder> {
        self.trail.last().map(|hop| &hop.who)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkBoard {
    pub needs_you: Vec<WorkItem>,
    pub snoozed: Vec<WorkItem>,
    /// Everything moving, or done today, newest first.
    pub radar: Vec<WorkItem>,
    /// Tasks dropped today, kept so a drop can be undone.
    pub dropped: Vec<WorkItem>,
    pub counts: QuietRadarCounts,
}

impl WorkBoard {
    pub(crate) fn find(&self, key: &str) -> Option<&WorkItem> {
        (self.needs_you.iter())
            .chain(&self.snoozed)
            .chain(&self.radar)
            .chain(&self.dropped)
            .find(|item| item.key == key)
    }

    pub(crate) fn in_state(&self, state: WorkState) -> impl Iterator<Item = &WorkItem> {
        self.radar.iter().filter(move |item| item.state == state)
    }

    pub(crate) fn count(&self, state: WorkState) -> u32 {
        match state {
            WorkState::NeedsYou => self.counts.needs_you,
            WorkState::Running => self.counts.running,
            WorkState::BlockedExternal => self.counts.blocked_external,
            WorkState::WithOthers => self.counts.with_others,
            WorkState::Done => self.counts.done_today,
        }
    }
}

pub(crate) struct Sources<'a> {
    pub tasks: Option<&'a ProjectTasks>,
    /// The project's calls, those the person just answered left out.
    pub calls: Vec<&'a PersonCall>,
    /// Names the project's agents go by, drawn as "Agents".
    pub agents: HashSet<&'a str>,
    /// Where today starts on the person's clock, Unix ms.
    pub today: u64,
}

pub(crate) fn project(from: Sources) -> WorkBoard {
    let mut board = WorkBoard::default();
    let Some(stream) = from.tasks.and_then(|tasks| tasks.work.as_ref()) else {
        return board;
    };
    let answered = |id: &str| !from.calls.iter().any(|call| call.id == id);
    for item in &stream.items {
        let call = (item.ask_id.as_deref()).and_then(|id| from.calls.iter().find(|c| c.id == id));
        if item.state == WorkState::NeedsYou && item.ask_id.as_deref().is_some_and(answered) {
            continue;
        }
        let shown = of_item(item, call.copied(), &from);
        match shown.state {
            WorkState::NeedsYou => board.needs_you.push(shown),
            WorkState::Done if !item.is_done_today() => {}
            _ => board.radar.push(shown),
        }
    }
    board.counts = counts(stream, &board);
    board.needs_you.sort_by(|one, other| {
        (other.production)
            .cmp(&one.production)
            .then(one.since.cmp(&other.since))
    });
    board.radar.sort_by_key(|one| std::cmp::Reverse(one.since));
    board.snoozed = snoozed(&from);
    board.dropped = dropped(&from);
    board
}

/// The core's counts, less the calls the person answered a moment ago.
fn counts(stream: &WorkStreamView, board: &WorkBoard) -> QuietRadarCounts {
    QuietRadarCounts {
        needs_you: board.needs_you.len() as u32,
        ..stream.counts
    }
}

fn of_item(item: &WorkStreamItem, call: Option<&PersonCall>, from: &Sources) -> WorkItem {
    let holder = |name: &str| holder_of(name, &from.agents);
    let trail = (item.baton_history.iter())
        .map(|hop| BatonHop {
            who: holder(&hop.actor),
            at: hop.at,
            note: Some(hop.summary.clone()).filter(|words| !words.trim().is_empty()),
            groups: groups(hop.from_group.as_deref(), hop.to_group.as_deref()),
        })
        .collect();
    let row_agent = (item.task_id)
        .and_then(|id| {
            from.tasks?
                .rows
                .iter()
                .find(|row| row.of == TaskOf::Task { id })
        })
        .and_then(|row| row.holder.as_ref())
        .map(|holder| holder.agent_id.clone());
    let pages = call
        .map(|call| call.pages().collect::<Vec<_>>())
        .unwrap_or_default();
    WorkItem {
        key: item.id.clone(),
        task: item.task_id,
        call: item.ask_id.clone().filter(|_| call.is_some()),
        title: item.title.clone(),
        state: item.state,
        production: item.trust_tier == WorkTrustTier::Production,
        since: item.updated_at,
        line: item.one_line_summary.clone(),
        context: call.and_then(context_of),
        ask: (call.filter(|_| item.state == WorkState::NeedsYou)).map(|call| call.question.clone()),
        requester: (item.requester.as_deref()).map_or(Holder::You, holder),
        group: item.group.clone(),
        stage: item.stage.clone(),
        choices: (item.quick_actions.iter())
            .map(|action| Choice {
                id: action.id.clone(),
                label: action.label.clone(),
                detail: action.detail.clone(),
                picked: action.recommended,
            })
            .collect(),
        proof: call
            .map(proof_of)
            .unwrap_or_else(|| item.proof_summary.iter().cloned().collect()),
        runs: call.and_then(|call| call.action.clone()),
        outputs: (item.artifact_ids.iter())
            .map(|id| Output {
                page: id.clone(),
                title: (pages.iter().find(|page| &page.id == id)).map(|page| page.title.clone()),
            })
            .collect(),
        trail,
        blocker: item.external_blocker.clone(),
        agent: call.map(|call| call.asker.agent_id.clone()).or(row_agent),
        snoozed_until: None,
        dropped: None,
    }
}

/// A name from the core: the person, a teammate by name, or one of the project's agents.
fn holder_of(name: &str, agents: &HashSet<&str>) -> Holder {
    let bare = name.trim_start_matches('@');
    match bare {
        "You" => Holder::You,
        "Owner" | "Team" => Holder::Agents,
        _ if agents.contains(bare) => Holder::Agents,
        _ => Holder::Person(bare.to_owned()),
    }
}

fn groups(from: Option<&str>, to: Option<&str>) -> Option<String> {
    match (from, to) {
        (Some(from), Some(to)) if from != to => Some(format!("{from} → {to}")),
        (_, Some(one)) | (Some(one), None) => Some(one.to_owned()),
        (None, None) => None,
    }
}

fn context_of(call: &PersonCall) -> Option<String> {
    (call.context.clone())
        .or_else(|| (call.headline != call.name()).then(|| call.headline.clone()))
        .filter(|words| !words.trim().is_empty())
}

fn proof_of(call: &PersonCall) -> Vec<String> {
    let mut proof: Vec<String> = (call.evidence.iter())
        .map(|evidence| evidence.what.clone())
        .collect();
    proof.extend((call.assumption.iter()).map(|assumed| t!("Assumes {what}", what = assumed)));
    proof.extend((call.against.iter()).map(|against| t!("Against: {what}", what = against)));
    proof
}

/// Snoozed calls sit out of the core's stream until their deck; the person can wake them early.
fn snoozed(from: &Sources) -> Vec<WorkItem> {
    let mut items: Vec<WorkItem> = (from.calls.iter())
        .filter(|call| call.state == CallState::Open && call.snoozed() && call.forwarded.is_none())
        .map(|call| {
            let requester = match &call.from_person {
                Some(person) => Holder::Person(person.name.clone()),
                None => Holder::You,
            };
            WorkItem {
                key: format!("call:{}", call.id),
                task: None,
                call: Some(call.id.clone()),
                title: call.name().to_owned(),
                state: WorkState::NeedsYou,
                production: call.action.is_some(),
                since: call.raised_at,
                line: call.question.clone(),
                context: context_of(call),
                ask: Some(call.question.clone()),
                requester: requester.clone(),
                group: None,
                stage: None,
                choices: Vec::new(),
                proof: proof_of(call),
                runs: call.action.clone(),
                outputs: Vec::new(),
                trail: vec![BatonHop {
                    who: requester,
                    at: call.raised_at,
                    note: None,
                    groups: None,
                }],
                blocker: None,
                agent: Some(call.asker.agent_id.clone()),
                snoozed_until: call.snoozed_until,
                dropped: None,
            }
        })
        .collect();
    items.sort_by_key(|item| item.snoozed_until.unwrap_or(u64::MAX));
    items
}

/// Tasks dropped today, which the core leaves out of the stream.
fn dropped(from: &Sources) -> Vec<WorkItem> {
    let Some(tasks) = from.tasks else {
        return Vec::new();
    };
    (tasks.rows.iter())
        .filter(|row| row.section == TaskSection::Dropped && row.since >= from.today)
        .filter_map(|row| {
            let TaskOf::Task { id } = row.of else {
                return None;
            };
            let why = row.dropped.as_ref().map(|dropped| dropped.why.clone());
            Some(WorkItem {
                key: format!("task:{id}"),
                task: Some(id),
                call: None,
                title: row.title.clone(),
                state: WorkState::Done,
                production: false,
                since: row.since,
                line: why.clone().unwrap_or_else(|| t!("Dropped").to_owned()),
                context: None,
                ask: None,
                requester: Holder::You,
                group: None,
                stage: None,
                choices: Vec::new(),
                proof: Vec::new(),
                runs: None,
                outputs: Vec::new(),
                trail: Vec::new(),
                blocker: None,
                agent: row.holder.as_ref().map(|holder| holder.agent_id.clone()),
                snoozed_until: None,
                dropped: Some(why.unwrap_or_default()),
            })
        })
        .collect()
}
