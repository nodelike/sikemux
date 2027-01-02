//! What the Work surface draws: the core's Work stream for the project (ADR 0010), joined with
//! the call each card answers so the card can say what is asked. States, trust, counts, hand-offs
//! and outside waits are the core's; this only shapes them for drawing.

use std::collections::HashMap;

use sikemux_calls::harness::ListedPage;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::chat::ChatTrigger;
use sikemux_view::task_list::{ProjectTasks, TaskOf, TaskSection};
pub(crate) use sikemux_view::work::{ExternalBlocker, WorkState};
use sikemux_view::work::{
    InternalWait, InternalWaitKind, StandingSummary, WorkLifecycle, WorkRule, WorkStreamItem,
    WorkTrustTier,
};

/// Who held a Work, as the list names them: never an agent's name or harness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    You,
    Person(String),
    /// A teammate, through agents of their own.
    PersonsAgents(String),
    Agents,
}

impl Holder {
    /// Who answers for it: a teammate and their own agents are one side.
    fn side(&self) -> Option<&str> {
        match self {
            Self::Person(name) | Self::PersonsAgents(name) => Some(name),
            Self::You | Self::Agents => None,
        }
    }

    fn same_side(&self, other: &Self) -> bool {
        self == other || self.side().is_some_and(|side| Some(side) == other.side())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hop {
    pub who: Holder,
    /// The agent that did it, by bare name: one of ours, or the teammate's own.
    pub agent: Option<String>,
    pub at: u64,
    pub note: Option<String>,
    /// The org's own groups it passed from and to, when it has any.
    pub from: Option<String>,
    pub to: Option<String>,
}

impl Hop {
    /// The groups a hop passed between, in the org's own words.
    pub(crate) fn groups(&self) -> Option<String> {
        match (self.from.as_deref(), self.to.as_deref()) {
            (Some(from), Some(to)) if from != to => {
                Some(t!("{from} to {to}", from = from, to = to))
            }
            (_, Some(one)) | (Some(one), None) => Some(one.to_owned()),
            (None, None) => None,
        }
    }
}

/// Who has a Work right now, or what it waits for, as its With column says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum With {
    Holder(Holder),
    /// A party outside the org that has stopped it.
    Outside {
        label: String,
        /// The core's free-form brand hint, for the party's mark.
        hint: Option<String>,
    },
    /// CI, a run or a check it waits to see pass.
    Check {
        label: String,
        hint: Option<String>,
    },
    /// Other Work that comes first.
    Work(String),
    Nobody,
}

/// One line of a Work's Activity, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Event {
    pub who: Holder,
    pub agent: Option<String>,
    pub at: u64,
    pub note: Option<String>,
    pub handoff: Option<Handoff>,
}

/// A change of hands: who had it before, and for how long.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Handoff {
    pub from: Holder,
    pub from_agent: Option<String>,
    pub held: u64,
    pub from_group: Option<String>,
    pub to_group: Option<String>,
    pub groups: Option<String>,
}

/// Whether a Work ends once done, or stands and keeps watching. Anyone may switch it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    #[default]
    Finite,
    Standing,
}

/// An artifact the Work made or points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    pub page: String,
    pub title: Option<String>,
    pub version: Option<u64>,
    /// The id of its newest version, its own while it is that one.
    pub latest: String,
    pub from: Option<OutputFrom>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OutputFrom {
    Agent(String),
    /// A person who shared it, by name.
    Shared(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkItem {
    /// The core's id for the Work.
    pub key: String,
    pub task: Option<u64>,
    /// The call it answers, while one is open.
    pub call: Option<String>,
    /// Every call still open on it, `call` among them, the next to answer first.
    pub asks: Vec<String>,
    /// Optional openable external link (e.g. PR or ticket URL) when there is no local source.
    pub external_url: Option<String>,
    pub title: String,
    pub state: WorkState,
    pub lifecycle: Lifecycle,
    pub production: bool,
    /// When it last moved, Unix ms.
    pub since: u64,
    /// The core's one line on where it stands.
    pub line: String,
    /// What was asked for, as the stream carries it: cut short, on one line.
    pub request: Option<String>,
    /// Why it is here, when the asker said more than the line.
    pub context: Option<String>,
    pub requester: Holder,
    /// The agent that filed it, by bare name.
    pub requester_agent: Option<String>,
    /// Who answers for it, when the core names someone.
    pub owner: Option<Holder>,
    /// The agent that has it, by bare name: only the memo says it, but a search finds the Work
    /// by it.
    pub owner_agent: Option<String>,
    pub group: Option<String>,
    pub stage: Option<String>,
    pub outputs: Vec<Output>,
    pub trail: Vec<Hop>,
    pub blocker: Option<ExternalBlocker>,
    /// Whether the core can look at that blocker again on demand.
    pub can_check: bool,
    pub internal_wait: Option<InternalWait>,
    /// The agent to steer it through, when one holds it.
    pub agent: Option<String>,
    pub snoozed_until: Option<u64>,
    /// Why it was dropped, for a dropped task still undoable today.
    pub dropped: Option<String>,
    /// How a standing Work has been doing between runs.
    pub standing: Option<StandingSummary>,
    /// What wakes it, only those bound to this Work.
    pub triggers: Vec<ChatTrigger>,
    /// The playbook rules in force, its own and inherited.
    pub rules: Vec<WorkRule>,
}

impl WorkItem {
    /// Who has it now or what it waits for, and since when. Finished Work is with no one.
    pub(crate) fn with(&self) -> Option<(With, u64)> {
        match self.state {
            WorkState::Done => return None,
            WorkState::NeedsYou => return Some((With::Holder(Holder::You), self.since)),
            _ => {}
        }
        if let Some(wait) = &self.internal_wait {
            let with = match wait.kind {
                InternalWaitKind::Unassigned => With::Nobody,
                InternalWaitKind::Dependency => With::Work(waited_for(&wait.label)),
            };
            return Some((with, wait.since));
        }
        if let Some(blocker) = &self.blocker {
            let hint = blocker.source_hint.clone();
            let with = match self.state {
                WorkState::BlockedExternal => With::Outside {
                    label: blocker.label.clone(),
                    hint,
                },
                _ => With::Check {
                    label: waited_for(&blocker.label),
                    hint,
                },
            };
            return Some((with, blocker.since));
        }
        if let (WorkState::WithOthers, Some(owner)) = (self.state, &self.owner) {
            return Some((With::Holder(owner.clone()), self.since));
        }
        if let (WorkState::Running, Some(owner)) = (self.state, &self.owner) {
            let since = (self.trail.iter().rev())
                .take_while(|hop| hop.who == *owner && hop.agent == self.owner_agent)
                .last()
                .map_or(self.since, |hop| hop.at);
            return Some((With::Holder(owner.clone()), since));
        }
        if let Some(last) = self.trail.last() {
            let since = (self.trail.iter().rev())
                .take_while(|hop| hop.who == last.who)
                .last()
                .map_or(last.at, |hop| hop.at);
            return Some((With::Holder(last.who.clone()), since));
        }
        let holder = (self.owner.clone()).unwrap_or_else(|| self.requester.clone());
        Some((With::Holder(holder), self.since))
    }

    /// The agent behind [`Self::with`]'s holder, by bare name.
    pub(crate) fn with_agent(&self) -> Option<&str> {
        let (With::Holder(holder), _) = self.with()? else {
            return None;
        };
        if self.owner.as_ref() == Some(&holder) {
            return self.owner_agent.as_deref();
        }
        (self.trail.last())
            .filter(|hop| hop.who == holder)
            .and_then(|hop| hop.agent.as_deref())
    }

    /// Nobody has it, so there is no one to watch, open or steer.
    pub(crate) fn unowned(&self) -> bool {
        (self.internal_wait.as_ref()).is_some_and(|wait| wait.kind == InternalWaitKind::Unassigned)
    }

    /// Who finished it, once it is done.
    pub(crate) fn finisher(&self) -> Option<(&Holder, Option<&str>)> {
        (self.trail.last())
            .filter(|_| self.state == WorkState::Done)
            .map(|hop| (&hop.who, hop.agent.as_deref()))
    }

    /// How many times it changed hands or moved between org groups.
    pub(crate) fn handoffs(&self) -> usize {
        (self.trail.windows(2))
            .filter(|pair| matches!(pair, [one, other] if is_handoff(one, other)))
            .count()
    }

    /// Everyone who touched it, each once, in the order they first did; `besides` left out.
    pub(crate) fn participants(&self, besides: Option<&Holder>) -> Vec<Holder> {
        let mut seen: Vec<Holder> = Vec::new();
        let all = std::iter::once(&self.requester)
            .chain(self.trail.iter().map(|hop| &hop.who))
            .chain(self.owner.iter());
        for who in all {
            let known = besides.into_iter().chain(&seen);
            if !known.into_iter().any(|held| held.same_side(who)) {
                seen.push(who.clone());
            }
        }
        seen
    }

    /// The teammates on it, or whose agents are, by first name.
    pub(crate) fn teammates(&self) -> Vec<String> {
        (self.participants(None).iter())
            .filter_map(Holder::side)
            .map(|name| name.split_whitespace().next().unwrap_or(name).to_owned())
            .collect()
    }

    /// Every update and change of hands, newest first.
    pub(crate) fn activity(&self) -> Vec<Event> {
        let mut events = Vec::with_capacity(self.trail.len());
        let mut held_since = self.trail.first().map_or(0, |hop| hop.at);
        let mut before: Option<&Hop> = None;
        for hop in &self.trail {
            let handoff = before
                .filter(|before| is_handoff(before, hop))
                .map(|before| {
                    let start = held_since;
                    held_since = hop.at;
                    Handoff {
                        from: before.who.clone(),
                        from_agent: before.agent.clone(),
                        held: hop.at.saturating_sub(start),
                        from_group: hop.from.clone(),
                        to_group: hop.to.clone(),
                        groups: hop.groups(),
                    }
                });
            events.push(Event {
                who: hop.who.clone(),
                agent: hop.agent.clone(),
                at: hop.at,
                note: hop.note.clone(),
                handoff,
            });
            before = Some(hop);
        }
        events.reverse();
        events
    }
}

fn is_handoff(before: &Hop, hop: &Hop) -> bool {
    !before.who.same_side(&hop.who)
        || matches!(
            (hop.from.as_deref(), hop.to.as_deref()),
            (Some(from), Some(to)) if from != to
        )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkBoard {
    pub needs_you: Vec<WorkItem>,
    pub snoozed: Vec<WorkItem>,
    /// Everything moving, then done today: by state, newest first within each.
    pub radar: Vec<WorkItem>,
    /// Tasks dropped today, kept so a drop can be undone.
    pub dropped: Vec<WorkItem>,
}

impl WorkBoard {
    /// Every Work it holds, in the order the list draws them.
    pub(crate) fn everything(&self) -> impl Iterator<Item = &WorkItem> {
        (self.needs_you.iter())
            .chain(&self.snoozed)
            .chain(&self.radar)
            .chain(&self.dropped)
    }

    pub(crate) fn find(&self, key: &str) -> Option<&WorkItem> {
        self.everything().find(|item| item.key == key)
    }
}

pub(crate) struct Sources<'a> {
    pub tasks: Option<&'a ProjectTasks>,
    /// The project's calls, those the person just answered left out.
    pub calls: Vec<&'a PersonCall>,
    pub pages: &'a crate::pages::Pages,
    /// Where today starts on the person's clock, Unix ms.
    pub today: u64,
}

pub(crate) fn project(from: Sources) -> WorkBoard {
    let mut board = WorkBoard::default();
    let Some(stream) = from.tasks.and_then(|tasks| tasks.work.as_ref()) else {
        return board;
    };
    let holders = holders(&from);
    for item in &stream.items {
        // Once its last ask is answered here, a Work goes on with its agent and a lone ask is gone.
        let answered = item.state == WorkState::NeedsYou && !waits(item, &from.calls);
        if answered && item.task_id.is_none() {
            continue;
        }
        let call = ask_of(item, &from.calls);
        let mut shown = of_item(item, call, &from.calls, &holders, from.pages);
        shown.asks = asks_of(item, &from.calls);
        if answered {
            shown.state = WorkState::Running;
        }
        match shown.state {
            WorkState::NeedsYou => board.needs_you.push(shown),
            WorkState::Done if !item.is_done_today() => {}
            _ => board.radar.push(shown),
        }
    }
    sikemux_base::sort::by(&mut board.needs_you, |one, other| {
        (other.production)
            .cmp(&one.production)
            .then(one.since.cmp(&other.since))
    });
    sikemux_base::sort::by(&mut board.radar, |one, other| {
        (one.state.sort_rank())
            .cmp(&other.state.sort_rank())
            .then(other.since.cmp(&one.since))
            .then_with(|| one.key.cmp(&other.key))
    });
    board.snoozed = snoozed(&from);
    board.dropped = dropped(&from);
    board
}

/// The ask `item` shows: the one the core chose, or once that is answered here, the next one
/// still waiting for the person.
fn ask_of<'a>(item: &WorkStreamItem, calls: &[&'a PersonCall]) -> Option<&'a PersonCall> {
    let find = |id: &str| calls.iter().copied().find(|call| call.id == id);
    (item.ask_id.as_deref()).and_then(find).or_else(|| {
        (item.linked_ask_ids.iter())
            .filter_map(|id| find(id))
            .find(|call| call.waits_on_person())
    })
}

/// Every ask still open on `item`, in the core's order.
fn asks_of(item: &WorkStreamItem, calls: &[&PersonCall]) -> Vec<String> {
    let linked = item.linked_ask_ids.iter();
    let lone = (item.ask_id.iter()).filter(|id| !item.linked_ask_ids.contains(id));
    (lone.chain(linked))
        .filter(|id| calls.iter().any(|call| call.id == **id))
        .cloned()
        .collect()
}

/// Whether `item` still needs the person: one of its asks, when it has any, is not answered yet.
fn waits(item: &WorkStreamItem, calls: &[&PersonCall]) -> bool {
    item.state == WorkState::NeedsYou && (item.ask_id.is_none() || ask_of(item, calls).is_some())
}

/// How many Works need the person, without laying out the board.
pub(crate) fn waiting(from: &Sources) -> usize {
    let stream = from.tasks.and_then(|tasks| tasks.work.as_ref());
    (stream.iter().flat_map(|stream| &stream.items))
        .filter(|item| waits(item, &from.calls))
        .count()
}

/// The agent holding each task, read once so a long board is not searched for every Work.
fn holders<'a>(from: &Sources<'a>) -> HashMap<u64, Option<&'a str>> {
    let mut holders = HashMap::new();
    for row in from.tasks.iter().flat_map(|tasks| &tasks.rows) {
        if let TaskOf::Task { id } = row.of {
            let agent = row.holder.as_ref().map(|holder| holder.agent_id.as_str());
            holders.entry(id).or_insert(agent);
        }
    }
    holders
}

fn of_item(
    item: &WorkStreamItem,
    call: Option<&PersonCall>,
    all_calls: &[&PersonCall],
    holders: &HashMap<u64, Option<&str>>,
    listed_pages: &crate::pages::Pages,
) -> WorkItem {
    let trail = (item.baton_history.iter())
        .map(|hop| Hop {
            who: holder_of(&hop.actor, hop.agent),
            agent: match hop.agent {
                true => agent_name(&hop.actor),
                false => hop.through.as_deref().and_then(agent_name),
            },
            at: hop.at,
            note: hop_note(&hop.summary, hop.through.as_deref()),
            from: hop.from_group.clone(),
            to: hop.to_group.clone(),
        })
        .collect();
    let row_agent = (item.task_id)
        .and_then(|id| *holders.get(&id)?)
        .map(str::to_owned);
    let pages = call
        .map(|call| call.pages().collect::<Vec<_>>())
        .unwrap_or_default();
    WorkItem {
        key: item.id.clone(),
        task: item.task_id,
        call: call.map(|call| call.id.clone()),
        asks: Vec::new(),
        external_url: item.external_url.clone(),
        title: item.title.clone(),
        state: item.state,
        lifecycle: match item.lifecycle {
            WorkLifecycle::Finite => Lifecycle::Finite,
            WorkLifecycle::Standing => Lifecycle::Standing,
        },
        production: item.trust_tier == WorkTrustTier::Production,
        since: item.updated_at,
        line: item.one_line_summary.clone(),
        request: item.details.clone().filter(|_| item.task_id.is_some()),
        context: (call.and_then(context_of))
            .or_else(|| (item.details.as_deref().map(plain)).filter(|_| item.task_id.is_none())),
        requester: (item.requester.as_deref())
            .map_or(Holder::You, |name| holder_of(name, item.requester_agent)),
        requester_agent: (item.requester.as_deref())
            .filter(|_| item.requester_agent)
            .and_then(agent_name),
        owner: (item.owner.as_deref())
            .filter(|name| !name.trim().is_empty())
            .map(|name| match holder_of(name, item.owner_agent) {
                Holder::Person(name) if item.owner_through.is_some() => Holder::PersonsAgents(name),
                holder => holder,
            }),
        owner_agent: match item.owner_agent {
            true => item.owner.as_deref().and_then(agent_name),
            false => item.owner_through.as_deref().and_then(agent_name),
        },
        group: item.group.clone(),
        stage: item.stage.clone(),
        outputs: {
            let mut outputs: Vec<Output> = Vec::with_capacity(item.artifact_ids.len());
            for id in &item.artifact_ids {
                let listed = listed_pages.page(id);
                let output = Output {
                    page: id.clone(),
                    title: (pages.iter().find(|page| &page.id == id))
                        .map(|page| page.title.clone())
                        .or_else(|| listed.map(|page| page.title.clone()))
                        .or_else(|| {
                            all_calls
                                .iter()
                                .flat_map(|call| call.pages())
                                .find(|page| &page.id == id)
                                .map(|page| page.title.clone())
                        }),
                    version: listed.map(|page| page.version),
                    latest: listed_pages.listed_as(id).to_owned(),
                    from: listed.and_then(output_from),
                };
                if let Some(existing) = outputs
                    .iter_mut()
                    .find(|kept| kept.page == output.page || kept.latest == output.latest)
                {
                    let replace = (output.page == output.latest
                        && existing.page != existing.latest)
                        || output.version > existing.version;
                    if replace {
                        *existing = output;
                    }
                } else {
                    outputs.push(output);
                }
            }
            outputs
        },
        trail,
        blocker: item.external_blocker.clone(),
        can_check: item.can_check_external(),
        internal_wait: item.internal_wait.clone(),
        agent: call.map(|call| call.asker.agent_id.clone()).or(row_agent),
        snoozed_until: None,
        dropped: None,
        standing: item.standing.clone(),
        triggers: item.triggers.clone(),
        rules: item.rules.clone(),
    }
}

fn output_from(page: &ListedPage) -> Option<OutputFrom> {
    match &page.from_teammate {
        Some(sender) => Some(OutputFrom::Shared(sender.person.name.clone())),
        None => agent_name(&page.agent).map(OutputFrom::Agent),
    }
}

/// A name from the core: the person, a teammate by name, or one of the agents, drawn as one.
fn holder_of(name: &str, agent: bool) -> Holder {
    match name.trim_start_matches('@') {
        _ if agent => Holder::Agents,
        "You" => Holder::You,
        bare => Holder::Person(shown_name(bare)),
    }
}

/// An agent's own name, or none when the core could only say it was one of them.
fn agent_name(name: &str) -> Option<String> {
    let bare = name.trim().trim_start_matches('@');
    (!bare.is_empty() && bare != "Agents").then(|| bare.to_owned())
}

/// What a hop did. The core's words for a teammate's hop open with their agent, which the line
/// already names.
fn hop_note(summary: &str, through: Option<&str>) -> Option<String> {
    let summary = summary.trim();
    let named = through.map(|name| format!("@{}", name.trim_start_matches('@')));
    let told = match summary.split_once(" · ") {
        Some((who, rest)) if named.as_deref().is_some_and(|name| opens_with(who, name)) => rest,
        None if named
            .as_deref()
            .is_some_and(|name| opens_with(summary, name)) =>
        {
            ""
        }
        _ => summary,
    };
    match (told.is_empty(), summary.is_empty()) {
        (false, _) => Some(told.to_owned()),
        (true, false) => Some(t!("Picked up work").to_owned()),
        (true, true) => None,
    }
}

/// Whether `label` is only the agent `name`, with or without its harness in brackets.
fn opens_with(label: &str, name: &str) -> bool {
    label
        .strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || (rest.starts_with(" (") && rest.ends_with(')')))
}

/// A name fit for a row: an address keeps only what comes before its `@`.
fn shown_name(name: &str) -> String {
    match name.split_once('@') {
        Some((local, domain)) if !local.is_empty() && domain.contains('.') => local.to_owned(),
        _ => name.to_owned(),
    }
}

/// What a wait is for: its row already says Waiting, so the core's words start past that.
fn waited_for(label: &str) -> String {
    let what = label.strip_prefix("Waiting on ").unwrap_or(label);
    let mut letters = what.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

fn context_of(call: &PersonCall) -> Option<String> {
    (call.context.as_deref().map(plain))
        .or_else(|| (call.headline != call.name()).then(|| call.headline.clone()))
        .filter(|words| !words.trim().is_empty())
}

/// `text` with its markdown taken off, for lines drawn as plain words.
fn plain(text: &str) -> String {
    let words = sikemux_markdown::words(text);
    match words.trim() {
        "" => text.to_owned(),
        words => words.to_owned(),
    }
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
                asks: vec![call.id.clone()],
                external_url: None,
                title: call.name().to_owned(),
                state: WorkState::NeedsYou,
                lifecycle: Lifecycle::Finite,
                production: call.action.is_some(),
                since: call.raised_at,
                line: call.question.clone(),
                request: None,
                context: context_of(call),
                requester: requester.clone(),
                requester_agent: None,
                owner: None,
                owner_agent: None,
                group: None,
                stage: None,
                outputs: Vec::new(),
                trail: vec![Hop {
                    who: requester,
                    agent: None,
                    at: call.raised_at,
                    note: None,
                    from: None,
                    to: None,
                }],
                blocker: None,
                can_check: false,
                internal_wait: None,
                agent: Some(call.asker.agent_id.clone()),
                snoozed_until: call.snoozed_until,
                dropped: None,
                standing: None,
                triggers: Vec::new(),
                rules: Vec::new(),
            }
        })
        .collect();
    sikemux_base::sort::by_key(&mut items, |item| item.snoozed_until.unwrap_or(u64::MAX));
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
                asks: Vec::new(),
                external_url: None,
                title: row.title.clone(),
                state: WorkState::Done,
                lifecycle: Lifecycle::Finite,
                production: false,
                since: row.since,
                line: why.clone().unwrap_or_else(|| t!("Dropped").to_owned()),
                request: None,
                context: None,
                requester: Holder::You,
                requester_agent: None,
                owner: None,
                owner_agent: None,
                group: None,
                stage: None,
                outputs: Vec::new(),
                trail: Vec::new(),
                blocker: None,
                can_check: false,
                internal_wait: None,
                agent: row.holder.as_ref().map(|holder| holder.agent_id.clone()),
                snoozed_until: None,
                dropped: Some(why.unwrap_or_default()),
                standing: None,
                triggers: Vec::new(),
                rules: Vec::new(),
            })
        })
        .collect()
}
