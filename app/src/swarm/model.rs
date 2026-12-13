//! What the Swarm page says of the core's view of the swarm: its counts, its groups and each
//! agent's line. The core works the facts out; this only orders and words them.

use gpui_kit::{App, Hsla, SharedString};
use sikemux_view::swarm_safety::{
    QueuedSpawnView, SwarmAgentState, SwarmAgentView, SwarmClashEdge, SwarmClashKind,
    SwarmHostView, SwarmSafetyView,
};
use sikemux_view::turn::TurnPhase;
use sikemux_view::worktree::WorkerSyncOutcome;

use crate::agents::rows::AgentRow;
use crate::theme::Tokens;
use crate::turn_line;

/// How many agents stand each way, as the page's header counts them.
#[derive(Default)]
pub struct Counts {
    pub working: usize,
    pub needs_you: usize,
    pub done: usize,
    pub frozen: usize,
    pub in_line: usize,
}

pub fn counts(view: &SwarmSafetyView) -> Counts {
    let of = |state: SwarmAgentState| view.agents.iter().filter(|a| a.state == state).count();
    Counts {
        working: of(SwarmAgentState::Working) + of(SwarmAgentState::Starting),
        needs_you: of(SwarmAgentState::NeedsYou),
        done: of(SwarmAgentState::Done),
        frozen: of(SwarmAgentState::Frozen),
        in_line: view.governor.queued_spawns.len(),
    }
}

/// One band of the wall: a host's agents, or a project's.
pub struct Group<'a> {
    pub key: String,
    pub name: String,
    /// The host the band is, when the wall is grouped by host.
    pub host: Option<&'a SwarmHostView>,
    pub agents: Vec<&'a SwarmAgentView>,
    /// The spawns waiting for room that will start in this band.
    pub queued: Vec<&'a QueuedSpawnView>,
    /// What the band's agents spend an hour, together.
    pub burn: f64,
}

/// The view's agents in bands: by host, this one first, or by project. Within a band the chief
/// leads and the rest keep the order they started in, so a tile never moves as its state does.
pub fn groups(view: &SwarmSafetyView, by_project: bool) -> Vec<Group<'_>> {
    let mut groups: Vec<Group<'_>> = Vec::new();
    for agent in &view.agents {
        let key = match by_project {
            true => agent.project.clone(),
            false => agent.host_id.clone(),
        };
        let group = match groups.iter().position(|group| group.key == key) {
            Some(at) => groups.get_mut(at),
            None => {
                let host = (!by_project)
                    .then(|| view.hosts.iter().find(|host| host.host_id == key))
                    .flatten();
                let name = match by_project {
                    true => project_name(agent),
                    false => agent.host_name.clone(),
                };
                groups.push(Group {
                    key,
                    name,
                    host,
                    agents: Vec::new(),
                    queued: Vec::new(),
                    burn: 0.,
                });
                groups.last_mut()
            }
        };
        if let Some(group) = group {
            group.agents.push(agent);
            group.burn += agent.burn_rate_usd_per_hour;
        }
    }
    if !by_project {
        // A host with none of these agents still shows while it holds a line or runs its own.
        for host in &view.hosts {
            let busy = host.queued_spawns > 0 || host.active_agents > 0;
            if !groups.iter().any(|group| group.key == host.host_id) && busy {
                groups.push(Group {
                    key: host.host_id.clone(),
                    name: host.name.clone(),
                    host: Some(host),
                    agents: Vec::new(),
                    queued: Vec::new(),
                    burn: 0.,
                });
            }
        }
    }
    for queued in &view.governor.queued_spawns {
        let band = groups.iter_mut().find(|group| match by_project {
            true => group.key == queued.project,
            false => group.host.is_some_and(|host| host.is_local),
        });
        if let Some(band) = band {
            band.queued.push(queued);
        }
    }
    for group in &mut groups {
        group.agents.sort_by(|a, b| {
            (b.is_chief.cmp(&a.is_chief))
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.agent_id.cmp(&b.agent_id))
        });
    }
    groups.sort_by(|a, b| {
        let local = |group: &Group<'_>| group.host.is_some_and(|host| host.is_local);
        (local(b).cmp(&local(a))).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    groups
}

/// The project an agent works in, by the name its folder goes by.
pub fn project_name(agent: &SwarmAgentView) -> String {
    agent.project_name.clone().unwrap_or_else(|| {
        let folder = agent.project.trim_end_matches('/');
        folder.rsplit('/').next().unwrap_or(folder).to_owned()
    })
}

/// What an agent is called on its tile: its chat's title, else its name.
pub fn title(agent: &SwarmAgentView) -> String {
    (agent.title.clone())
        .filter(|title| !title.trim().is_empty())
        .or_else(|| agent.name.clone())
        .unwrap_or_else(|| t!("Untitled chat").to_owned())
}

/// An agent's `@name`, when it has one.
pub fn handle(agent: &SwarmAgentView) -> Option<String> {
    (agent.name.as_ref())
        .filter(|name| !name.is_empty())
        .map(|name| format!("@{name}"))
}

/// A name the core gave by id, as it is said in a line: `@name`, else "an agent". Some names
/// come with their `@` already on.
pub fn named(name: Option<&String>) -> String {
    match name.filter(|name| !name.is_empty()) {
        Some(name) => format!("@{}", name.trim_start_matches('@')),
        None => t!("an agent").to_owned(),
    }
}

/// The clash an agent is part of, the gravest first as the core orders them.
pub fn clash_of<'a>(view: &'a SwarmSafetyView, agent: &str) -> Option<&'a SwarmClashEdge> {
    (view.clashes.iter()).find(|clash| clash.agent_a == agent || clash.agent_b == agent)
}

/// What two agents clash over, in a few words: "Both changed retry.ts", "Both changed 3 files".
pub fn clash_words(clash: &SwarmClashEdge) -> String {
    let file = (clash.paths.first())
        .map(|path| path.rsplit('/').next().unwrap_or(path).to_owned())
        .filter(|_| clash.path_count <= 1);
    match (clash.kind, file) {
        (SwarmClashKind::SyncConflict, Some(file)) => t!("Sync clashed in {file}", file = file),
        (SwarmClashKind::SyncConflict, None) => {
            t!("Sync clashed in {count} files", count = clash.path_count)
        }
        (_, Some(file)) => t!("Both changed {file}", file = file),
        (_, None) => t!("Both changed {count} files", count = clash.path_count),
    }
}

/// What two agents clash over, short enough to sit on the line between them.
pub fn clash_label(clash: &SwarmClashEdge) -> String {
    match clash.paths.first() {
        Some(path) if clash.path_count <= 1 => path.rsplit('/').next().unwrap_or(path).to_owned(),
        _ => t!("{count} files", count = clash.path_count),
    }
}

/// How an agent's checkout stood when it was last brought up to its base.
#[derive(Clone, Copy, PartialEq)]
pub enum Synced {
    UpToDate,
    Clash,
    /// Left as it was: it had changes not yet committed, or its agent was mid-turn.
    Skipped,
    Failed,
}

pub fn synced(agent: &SwarmAgentView) -> Option<Synced> {
    let outcome = agent.worktree.as_ref()?.last_sync_outcome?;
    Some(match outcome {
        WorkerSyncOutcome::Synced | WorkerSyncOutcome::UpToDate => Synced::UpToDate,
        WorkerSyncOutcome::Conflict => Synced::Clash,
        WorkerSyncOutcome::SkippedDirty | WorkerSyncOutcome::SkippedBusy => Synced::Skipped,
        WorkerSyncOutcome::Error => Synced::Failed,
    })
}

/// Dollars an hour, as the page says a rate: "$2.10/h".
pub fn rate(usd_per_hour: f64) -> String {
    format!("{}/h", crate::ui::numbers::money(usd_per_hour.max(0.)))
}

/// Memory in gigabytes to one place, megabytes under a tenth of one: "2.4 GB", "86 MB".
pub fn memory(bytes: u64) -> String {
    const GB: f64 = 1024. * 1024. * 1024.;
    let gb = bytes as f64 / GB;
    match gb >= 0.1 {
        true => format!("{gb:.1} GB"),
        false => format!("{:.0} MB", bytes as f64 / (1024. * 1024.)),
    }
}

/// A host's memory in whole gigabytes, as it is sold: "48".
pub fn whole_gb(bytes: u64) -> String {
    format!("{:.0}", bytes as f64 / (1024. * 1024. * 1024.))
}

/// From this much memory a tile says the figure, in amber: an agent this heavy is worth a look.
pub const HEAVY_BYTES: u64 = 4_500 * 1024 * 1024;

/// The least an agent has spent for its tile to say so: under it the figure is only noise.
pub const WORTH_SAYING_USD: f64 = 0.05;

/// An agent's state as its dot shows it.
pub fn state_tint(state: SwarmAgentState, t: &Tokens) -> Option<Hsla> {
    match state {
        SwarmAgentState::Working | SwarmAgentState::Starting => Some(t.live),
        SwarmAgentState::NeedsYou => Some(t.warn),
        SwarmAgentState::Done | SwarmAgentState::Frozen => Some(t.accent),
        SwarmAgentState::Idle | SwarmAgentState::Asleep | SwarmAgentState::Stopped => None,
    }
}

fn state_word(state: SwarmAgentState) -> &'static str {
    match state {
        SwarmAgentState::Working => t!("Working"),
        SwarmAgentState::NeedsYou => t!("Needs you"),
        SwarmAgentState::Starting => t!("Starting"),
        SwarmAgentState::Idle => t!("Idle"),
        SwarmAgentState::Done => t!("Done"),
        SwarmAgentState::Asleep => t!("Asleep"),
        SwarmAgentState::Stopped => t!("Stopped"),
        SwarmAgentState::Frozen => t!("Frozen"),
    }
}

/// An agent's one line: the state's word in its colour, then what it is on. Nothing in it
/// counts time, so a wall at rest never draws again.
pub struct Line {
    pub word: SharedString,
    pub tint: Hsla,
    pub rest: SharedString,
}

pub fn line(agent: &SwarmAgentView, row: Option<&AgentRow>, cx: &App) -> Line {
    let t = Tokens::get(cx);
    // The word wears the dot's colour, so the two never say different things.
    let tint = state_tint(agent.state, t).unwrap_or(t.text_tertiary);
    let plain = || Line {
        word: state_word(agent.state).into(),
        tint,
        rest: SharedString::default(),
    };
    if agent.state == SwarmAgentState::Frozen {
        return plain();
    }
    let Some(turn) = row.and_then(|row| row.turn.as_ref()) else {
        return plain();
    };
    let maker = turn_line::maker(&agent.cli, cx);
    // A moment that never moves keeps the words free of a running clock.
    let Some(said) = turn_line::said(turn, &maker, turn.since) else {
        return plain();
    };
    // The last part of a turn at work or waiting on the person is how long it has been.
    let kept = match said.phase {
        TurnPhase::Working | TurnPhase::NeedsYou => said.parts.len().saturating_sub(1),
        TurnPhase::Waiting => 0,
        _ => said.parts.len(),
    };
    let rest = (said.parts.iter().take(kept))
        .map(|part| part.as_ref())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Line {
        word: said.word,
        tint,
        rest: rest.into(),
    }
}
