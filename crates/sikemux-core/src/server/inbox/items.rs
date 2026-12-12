use sikemux_view::host_stats::HostAlertKind;
use sikemux_view::inbox::{InboxCard, InboxItem, InboxKind, InboxNeed, InboxTier};
use sikemux_view::turn::WorkAt;
use sikemux_wire::protocol::{AgentGroup, AgentState, ChatInfo, SessionId, SessionInfo};

use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::text::clipped_line;

use super::super::board::{self, Summary};
use super::super::hosts::team::Role;
use super::super::{host_stats, hosts, memory, roster, sign_in_asks, stalls, vault, Core};
use super::agents::foreign_shown;
use super::handoff::handoff;
use super::{Fault, Turned};

const MAX_LINE_CHARS: usize = 200;
const DONE_UNCOMMITTED: &str = "Done, uncommitted";

#[derive(Clone)]
pub(super) enum Case {
    Permission,
    Question,
    Input,
    SignIn,
    HostAlert,
    Vault,
    BugReport,
    Looping,
    Stopped,
    NoProgress,
    Colliding,
    CheckFailing,
    StaleMemory,
    Failed(Option<Fault>),
    Changes,
    Finished,
    Working,
}

enum Wants {
    Person(InboxNeed),
    Nobody(Quiet),
}

enum Quiet {
    Review,
    Finished,
    Progress,
}

impl Case {
    fn placed(&self) -> (InboxKind, Wants) {
        use InboxNeed::{Decide, Fix, Unblock};
        match self {
            Case::Permission => (InboxKind::Permission, Wants::Person(Decide)),
            Case::Question => (InboxKind::Question, Wants::Person(Decide)),
            Case::Input => (InboxKind::Input, Wants::Person(Unblock)),
            Case::SignIn => (InboxKind::SignIn, Wants::Person(Unblock)),
            Case::Stopped | Case::NoProgress => (InboxKind::Held, Wants::Person(Unblock)),
            Case::Looping | Case::CheckFailing | Case::StaleMemory => {
                (InboxKind::Held, Wants::Person(Fix))
            }
            Case::Colliding => (InboxKind::Held, Wants::Person(Decide)),
            Case::HostAlert => (InboxKind::HostAlert, Wants::Person(Fix)),
            Case::Vault => (InboxKind::Vault, Wants::Person(Unblock)),
            Case::BugReport => (InboxKind::Permission, Wants::Person(Decide)),
            Case::Failed(Some(Fault::Account)) => (InboxKind::Failed, Wants::Person(Unblock)),
            Case::Failed(Some(Fault::Broke)) => (InboxKind::Failed, Wants::Person(Fix)),
            Case::Failed(Some(Fault::Retrying) | None) => {
                (InboxKind::Failed, Wants::Nobody(Quiet::Finished))
            }
            Case::Changes => (InboxKind::Changes, Wants::Nobody(Quiet::Review)),
            Case::Finished => (InboxKind::Finished, Wants::Nobody(Quiet::Finished)),
            Case::Working => (InboxKind::Working, Wants::Nobody(Quiet::Progress)),
        }
    }
}

/// Kinds with their own direct notification signal; every other kind (including SignIn) notifies via inbox.
pub(super) fn signalled(kind: InboxKind) -> bool {
    matches!(
        kind,
        InboxKind::Permission | InboxKind::Question | InboxKind::Input | InboxKind::Failed
    )
}

/// Pressing items block an agent until the person acts, so they rank ahead of older needs.
fn pressing(item: &InboxItem) -> bool {
    matches!(
        item.kind,
        InboxKind::Permission | InboxKind::Question | InboxKind::Input | InboxKind::SignIn
    ) || (item.kind == InboxKind::Vault && item.agent_id.is_some())
}

#[derive(Clone)]
pub(super) struct Agent {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) cli: Option<String>,
    pub(super) project: Option<String>,
    pub(super) title: Option<String>,
    pub(super) session: Option<SessionId>,
    pub(super) group: AgentGroup,
    pub(super) at: u64,
    pub(super) host: Option<String>,
}

pub(super) fn agents(core: &Core, chats: &[ChatInfo], sessions: &[SessionInfo]) -> Vec<Agent> {
    let project = |agent_id: &str| core.names().get(agent_id).map(|named| named.project);
    let mut agents: Vec<Agent> = chats
        .iter()
        .map(|chat| Agent {
            id: chat.agent_id.clone(),
            name: chat.name.clone(),
            cli: Some(chat.provider.clone()),
            project: project(&chat.agent_id)
                .or_else(|| Some(core.workspaces().project_of(&chat.cwd))),
            title: chat.title.clone(),
            session: None,
            group: chat.group,
            at: chat.active_at.unwrap_or(0),
            host: None,
        })
        .collect();
    for (session, agent_id) in roster::terminals(chats, sessions) {
        let Some(group) = session.group.filter(|_| session.running) else {
            continue;
        };
        agents.push(Agent {
            id: agent_id.to_owned(),
            name: session.agent_name.clone(),
            cli: session.agent_type.clone(),
            project: project(agent_id).or_else(|| {
                let folder = roster::terminal_folder(core, session)?;
                Some(core.workspaces().project_of(&folder))
            }),
            title: session.title.clone(),
            session: Some(session.id),
            group,
            at: session.active_at.unwrap_or(0),
            host: None,
        });
    }
    for agent in &mut agents {
        if agent.group == AgentGroup::Working {
            agent.at = core.seen().started_at(&agent.id).unwrap_or(agent.at);
        }
    }
    agents.extend(core.hosts().team.all().into_iter().map(|foreign| {
        let shown = foreign_shown(core, &foreign);
        Agent {
            host: Some(hosts::name_of(core, &foreign.host)),
            id: foreign.agent_id,
            name: shown.name,
            cli: Some(foreign.cli),
            project: Some(foreign.project),
            title: shown.titled.then_some(shown.title),
            session: None,
            group: match foreign.role == Role::Worker && core.hosts().reachable(&foreign.host) {
                true => shown.group,
                false => AgentGroup::Idle,
            },
            at: shown.active_at.unwrap_or(0),
        }
    }));
    agents
}

pub(super) fn gone_agent(core: &Core, agent_id: &str) -> Agent {
    let named = core.names().get(agent_id);
    Agent {
        id: agent_id.to_owned(),
        name: named.as_ref().map(|named| named.name.clone()),
        cli: None,
        project: named.map(|named| named.project).or_else(|| {
            let agent = core.workspaces().agent(agent_id)?;
            Some(core.workspaces().project_of(&agent.cwd))
        }),
        title: None,
        session: None,
        group: AgentGroup::Idle,
        at: core
            .agent_boundary_at(agent_id, false, &core.workspaces().saved_active_times())
            .unwrap_or(0),
        host: None,
    }
}

pub(super) fn item(id: String, case: Case, what: String, at: u64) -> InboxItem {
    let (kind, wants) = case.placed();
    let (tier, need) = match wants {
        Wants::Person(need) => (InboxTier::Needs, Some(need)),
        Wants::Nobody(Quiet::Review) => (InboxTier::Review, None),
        Wants::Nobody(Quiet::Finished) => (InboxTier::Finished, None),
        Wants::Nobody(Quiet::Progress) => (InboxTier::Progress, None),
    };
    InboxItem {
        heading: String::new(),
        about: None,
        id,
        tier,
        kind,
        need,
        agent_id: None,
        name: None,
        cli: None,
        project: None,
        project_name: None,
        title: None,
        what,
        detail: None,
        asked: None,
        at,
        session: None,
        feed: None,
        turn: None,
        card: None,
        gate: None,
        environment: None,
        evidence: None,
        hold: None,
        request_id: None,
        choices: None,
        question_id: None,
        answers: Vec::new(),
        pictures: Vec::new(),
        url: None,
        handoff: None,
        recordings: Vec::new(),
        host: None,
        host_alert: None,
        proof: None,
        folded_verified: false,
    }
}

fn rank(item: &InboxItem) -> (InboxTier, bool, i128, &str) {
    let at = i128::from(item.at);
    let at = if item.tier == InboxTier::Needs {
        at
    } else {
        -at
    };
    (item.tier, !pressing(item), at, &item.id)
}

pub(super) fn ranked(mut items: Vec<InboxItem>) -> Vec<InboxItem> {
    items.sort_by(|a, b| rank(a).cmp(&rank(b)));
    items
}

pub(super) trait About: Sized {
    fn by(self, agent_id: &str, agent: Option<&Agent>) -> Self;
    fn on_card(self, card: Option<&Summary>) -> Self;
}

impl About for InboxItem {
    fn by(mut self, agent_id: &str, agent: Option<&Agent>) -> Self {
        self.agent_id = Some(agent_id.to_owned());
        if let Some(agent) = agent {
            self.host = agent.host.clone();
            self.name = agent.name.clone();
            self.cli = agent.cli.clone();
            self.project = agent.project.clone();
            self.title = agent.title.clone();
            self.session = agent.session;
        }
        self
    }

    fn on_card(mut self, card: Option<&Summary>) -> Self {
        let Some(card) = card else {
            return self;
        };
        self.card = Some(InboxCard {
            project: card.project.clone(),
            id: card.id,
            title: card.title.clone(),
            goal: card.goal,
        });
        self.project.get_or_insert_with(|| card.project.clone());
        if self.agent_id.is_none() {
            self.agent_id = card.owner.clone();
            self.name = card.owner_name.clone();
        }
        for recording in &card.recordings {
            if !self
                .recordings
                .iter()
                .any(|kept| kept.path == recording.path)
            {
                self.recordings.push(recording.clone());
            }
        }
        self
    }
}

/// Canonical pair key so an item keeps a stable id regardless of agent order.
fn pair_id(one: &str, other: &str) -> String {
    if one <= other {
        format!("{one}:{other}")
    } else {
        format!("{other}:{one}")
    }
}

pub(super) fn agent_item(core: &Core, agent: &Agent, working: bool, turns: &Turned) -> InboxItem {
    let (ended_at, problem, recordings) = core.inbox().snapshot(&agent.id).unwrap_or_default();
    let card = board::agent_card(core, &agent.id);
    let mut item = if working {
        item(
            format!("agent:{}", agent.id),
            Case::Working,
            "Working".into(),
            agent.at,
        )
    } else {
        let mut handoff = handoff(core, &agent.id);
        handoff.result = card.as_ref().and_then(|card| card.result.clone());
        let done = turns.get(&agent.id).and_then(|turn| turn.done.as_ref());
        let proof = done.and_then(|done| done.proof.clone()).or_else(|| {
            agent.project.as_deref().and_then(|project| {
                board::verifier::badge_for_agent(core, project, &agent.id, None)
            })
        });
        let uncommitted = done.map_or(handoff.uncommitted, |done| {
            done.changes == WorkAt::Uncommitted
        });
        let proof_failed = proof
            .as_ref()
            .is_some_and(|badge| badge.state == sikemux_view::proof::ProofState::Failed)
            || done.is_some_and(|done| done.checks == sikemux_view::turn::ChecksStand::Failed);
        let proof_verified = proof
            .as_ref()
            .is_some_and(|badge| badge.state == sikemux_view::proof::ProofState::Verified);
        let landed_green = done.is_some_and(|done| {
            matches!(
                done.changes,
                WorkAt::Landed | WorkAt::Staged | WorkAt::Shipped
            )
        }) && (proof_verified
            || done.is_some_and(|done| done.checks == sikemux_view::turn::ChecksStand::Pass));
        let card_verified = card.as_ref().is_some_and(|card| card.done) && proof_verified;
        let (case, what, folded_verified) = match &problem {
            Some(problem) => (
                Case::Failed(problem.fault),
                "Ran into a problem".to_owned(),
                false,
            ),
            _ if proof_failed => (Case::Failed(None), "Check failed".to_owned(), false),
            _ if uncommitted => (Case::Changes, DONE_UNCOMMITTED.to_owned(), false),
            _ if landed_green || card_verified => (Case::Finished, "Verified".to_owned(), true),
            _ if card.as_ref().is_some_and(|card| card.done) => {
                (Case::Finished, "Done".to_owned(), false)
            }
            _ if handoff.edited > 0 => (
                Case::Changes,
                format!(
                    "Finished, changed {} {}",
                    handoff.edited,
                    if handoff.edited == 1 { "file" } else { "files" }
                ),
                false,
            ),
            _ => (Case::Finished, "Finished".to_owned(), false),
        };
        let mut item = item(
            format!("agent:{}", agent.id),
            case,
            what,
            ended_at.unwrap_or(agent.at),
        );
        item.detail = (problem.map(|problem| clipped_line(&problem.said, MAX_LINE_CHARS)))
            .or_else(|| {
                proof_failed
                    .then(|| proof.as_ref().map(|badge| badge.label.clone()))
                    .flatten()
            })
            .or_else(|| handoff.offer.clone());
        item.handoff = Some(handoff);
        item.proof = proof;
        item.folded_verified = folded_verified;
        item
    };
    if let Some(chat) = core.chats().get(&agent.id) {
        item.feed = Some(chat.feed.id().to_owned());
        item.turn = chat.feed.turn_start();
    }
    item.recordings = recordings;
    item.by(&agent.id, Some(agent)).on_card(card.as_ref())
}

fn needs(core: &Core, agents: &[Agent], sessions: &[SessionInfo]) -> Vec<InboxItem> {
    let find = |agent_id: &str| agents.iter().find(|agent| agent.id == agent_id);
    let mut items = Vec::new();
    for attention in core.chats().attentions() {
        let mut item = item(
            format!("permission:{}:{}", attention.agent_id, attention.id),
            Case::Permission,
            "Needs your permission".into(),
            attention.at,
        )
        .by(&attention.agent_id, find(&attention.agent_id));
        item.detail = attention
            .choices
            .command
            .clone()
            .or_else(|| attention.choices.title.clone())
            .map(|text| clipped_line(&text, MAX_LINE_CHARS));
        item.request_id = Some(attention.id);
        item.choices = Some(attention.choices);
        items.push(item);
    }
    let questions: Vec<_> = core
        .harness()
        .questions
        .for_person_on(core)
        .into_iter()
        .filter(|question| {
            core.person_calls()
                .question_snoozed_until(&question.id)
                .is_none()
        })
        .collect();
    for question in &questions {
        let case = Case::Question;
        let what = "Asks you".to_owned();
        let asker = find(&question.agent_id)
            .cloned()
            .unwrap_or_else(|| gone_agent(core, &question.agent_id));
        let mut item = item(format!("question:{}", question.id), case, what, question.at)
            .by(&question.agent_id, Some(&asker));
        let line = clipped_line(&question.text, MAX_LINE_CHARS);
        let asked = question.text.trim();
        item.asked = (asked != line).then(|| asked.to_owned());
        item.detail = Some(line);
        item.question_id = Some(question.id.clone());
        item.answers.clone_from(&question.answers);
        item.pictures.clone_from(&question.pictures);
        items.push(item);
    }
    for agent in agents {
        let Some((card, at)) = sign_in_asks::waiting(core, &agent.id) else {
            continue;
        };
        let mut item = item(
            format!("sign-in:{}", card.id),
            Case::SignIn,
            sign_in_asks::words(&card),
            at,
        )
        .by(&agent.id, Some(agent));
        item.detail = Some(card.why);
        items.push(item);
    }
    for (id, agent_id, what, detail, at) in core.agent_vault().all_waiting() {
        let mut item = item(id, Case::Vault, what, at).by(&agent_id, find(&agent_id));
        item.detail = detail.map(|text| clipped_line(&text, MAX_LINE_CHARS));
        items.push(item);
    }
    for (id, agent_id, what, detail, at) in core.bug_reports().all_waiting() {
        let mut item = item(id, Case::BugReport, what, at).by(&agent_id, find(&agent_id));
        item.detail = detail.map(|text| clipped_line(&text, MAX_LINE_CHARS));
        items.push(item);
    }
    for looped in core.harness().mailbox.loops() {
        let (agent, other) = &looped.agents;
        let other_name = core.names().name_or_id(other);
        let mut item = item(
            format!("loop:{}", pair_id(agent, other)),
            Case::Looping,
            format!("Keeps messaging {other_name} and nothing else"),
            looped.since,
        )
        .by(agent, find(agent));
        item.detail = Some(
            "Sikemux holds their messages to each other until one of them does other work or you write to one of them.".to_owned(),
        );
        items.push(item);
    }
    for stopped in core.harness().mailbox.stopped_agents() {
        let agent = &stopped.agent_id;
        let mut item = item(
            format!("stopped:{agent}"),
            Case::Stopped,
            format!(
                "Took {} turns in a row with nobody writing to it",
                stopped.turns
            ),
            stopped.since,
        )
        .by(agent, find(agent));
        item.detail = Some(
            "Triggers and other agents' messages wait until you, its lead or its chief write to it; anything written lets it go on.".to_owned(),
        );
        items.push(item);
    }
    for stall in core.stalls().for_person() {
        let agent = &stall.agent_id;
        let (title, detail) = match stall.kind {
            stalls::StallKind::NoTool => (
                format!(
                    "Working, but no tool call for {}",
                    stalls::quiet_for(stall.since)
                ),
                "It may be stuck, such as on a queued build. Open it to see where, or stop it.",
            ),
            stalls::StallKind::Silent => (
                format!(
                    "Working, but no output for {}",
                    stalls::quiet_for(stall.since)
                ),
                "It has streamed no output or tool calls and may be stuck waiting on the model. Open it to check, or stop it.",
            ),
        };
        let mut item = item(
            format!("no-progress:{agent}"),
            Case::NoProgress,
            title,
            stall.since,
        )
        .by(agent, find(agent));
        item.detail = Some(detail.to_owned());
        items.push(item);
    }
    for pair in core.collisions().pairs() {
        let (agent, other) = &pair.agents;
        let other_name = core.names().name_or_id(other);
        let mut item = item(
            format!("collide:{}", pair_id(agent, other)),
            Case::Colliding,
            format!("Keeps changing the same lines as {other_name}"),
            pair.since,
        )
        .by(agent, find(agent));
        item.detail = Some(format!(
            "They collided {} times in ten minutes, last in {}. Have one of them take the file, or tell them how to split it.",
            pair.times, pair.path
        ));
        items.push(item);
    }
    for stale in memory::stale(core) {
        let (what, why) = match &stale.said {
            Some((text, why)) => (
                format!("No longer holds: {}", clipped_line(text, MAX_LINE_CHARS)),
                format!("{} ", clipped_line(why, MAX_LINE_CHARS)),
            ),
            None => (
                "Sensitive knowledge no longer holds".to_owned(),
                String::new(),
            ),
        };
        let mut item = item(
            format!("memory:{}", stale.id),
            Case::StaleMemory,
            what,
            stale.at,
        );
        if let Some(agent) = &stale.agent {
            item = item.by(agent, find(agent));
        }
        item.project = (stale.project).map(|folder| folder.to_string_lossy().into_owned());
        item.detail = Some(format!("{why}Correct #{} or retire it.", stale.id));
        items.push(item);
    }
    for failing in core.checks().failing() {
        let names: Vec<String> = failing
            .agents
            .iter()
            .map(|agent| core.names().name_or_id(agent))
            .collect();
        let mut item = item(
            format!("check:{}", failing.project),
            Case::CheckFailing,
            match names.is_empty() {
                true => "The project's check keeps failing".to_owned(),
                false => format!(
                    "The project's check keeps failing after {}'s commits",
                    names.join(", ")
                ),
            },
            failing.since,
        );
        if let Some(agent) = failing.agents.last() {
            item = item.by(agent, find(agent));
        }
        item.project = Some(failing.project.clone());
        item.detail = failing
            .output
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| clipped_line(line, MAX_LINE_CHARS));
        items.push(item);
    }
    for session in sessions {
        let Some(agent_id) = &session.agent_id else {
            continue;
        };
        if !session.running
            || session.agent_state != Some(AgentState::Blocked)
            || questions
                .iter()
                .any(|question| &question.agent_id == agent_id)
        {
            continue;
        }
        items.push(
            item(
                format!("input:{agent_id}"),
                Case::Input,
                "Waits for you to type".into(),
                session.active_at.unwrap_or(0),
            )
            .by(agent_id, find(agent_id)),
        );
    }
    items
}

pub(crate) fn told(core: &Core) -> Vec<InboxItem> {
    let (chats, sessions) = core.ranked_infos();
    let agents = agents(core, &chats, &sessions);
    waiting(core, &agents, &sessions)
        .into_iter()
        .filter(|item| item.need.is_some() && !signalled(item.kind))
        .collect()
}

pub(super) fn waiting(core: &Core, agents: &[Agent], sessions: &[SessionInfo]) -> Vec<InboxItem> {
    let mut items = needs(core, agents, sessions);
    items.extend(host_alert_items(core));
    items.extend(vault_items(core));
    items
}

fn host_alert_items(core: &Core) -> Vec<InboxItem> {
    let alerts = host_stats::inbox_alerts(core);
    (alerts.into_iter())
        .map(|(host, name, alert)| {
            let (word, what) = match alert.kind {
                HostAlertKind::Memory if alert.pressure => {
                    ("memory", format!("Memory short, {}% used", alert.percent))
                }
                HostAlertKind::Memory => ("memory", format!("Memory {}% used", alert.percent)),
                HostAlertKind::Disk => ("disk", format!("Disk {}% full", alert.percent)),
                HostAlertKind::Cpu => ("cpu", format!("CPU {}% busy", alert.percent)),
                HostAlertKind::Offline => ("offline", "Out of reach".to_owned()),
                HostAlertKind::Unknown => ("unknown", String::new()),
            };
            let id = format!("host-alert:{}:{word}", host.as_deref().unwrap_or("here"));
            let mut item = item(id, Case::HostAlert, what, alert.since);
            item.title = Some(name);
            item.host = host;
            item.host_alert = Some(alert);
            item
        })
        .collect()
}

fn vault_items(core: &Core) -> Vec<InboxItem> {
    vault::waits(core)
        .into_iter()
        .map(|wait| {
            let mut item = item(wait.id, Case::Vault, wait.what, wait.since);
            item.title = Some(wait.title);
            item
        })
        .collect()
}

pub(super) fn foreign_items(core: &Core) -> Vec<InboxItem> {
    let mut items = Vec::new();
    for foreign in core.hosts().team.all() {
        let Some(said) = foreign.said.filter(|_| foreign.role == Role::Worker) else {
            continue;
        };
        if !core.hosts().reachable(&foreign.host) {
            continue;
        }
        let host = hosts::name_of(core, &foreign.host);
        items.extend(said.items.into_iter().map(|mut item| {
            item.host = Some(host.clone());
            item.project = Some(foreign.project.clone());
            item.session = None;
            item
        }));
    }
    items
}

pub(crate) fn foreign_attentions(core: &Core) -> Vec<sikemux_wire::protocol::Attention> {
    (core.hosts().team.all().into_iter())
        .filter(|foreign| foreign.role == Role::Worker && core.hosts().reachable(&foreign.host))
        .filter_map(|foreign| foreign.said)
        .flat_map(|said| said.attentions)
        .collect()
}
