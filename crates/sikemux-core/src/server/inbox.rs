//! Ranked inbox view and persisted latest-turn state shared across rail, notch, and phones.

mod agents;
mod handoff;
mod items;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::FailureKind;
use sikemux_view::inbox::{InboxHandoff, InboxRecording};
use sikemux_view::turn::{TurnState, WorkAt};

use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;

use super::board;
pub(crate) use super::chat::Fault;
use super::kept::Kept;
use super::turn_state;
use super::Core;

pub use sikemux_calls::inbox::DigestParams;

pub(crate) use agents::foreign_shown;
pub(crate) use handoff::{
    edited_checkouts, ever_edited, handoff_files, handoff_sync, uncommitted, uncommitted_files,
};
pub(crate) use items::{foreign_attentions, told};
pub(super) use view::read;
pub(crate) use view::{read_digest, view};

#[cfg(test)]
use self::agents::{agent_shown, in_teams_ranked};
#[cfg(test)]
use self::items::signalled;
#[cfg(test)]
use crate::server::device_view::DeviceViewCore;
#[cfg(test)]
use crate::server::workspace_state::WorkspaceParts;
#[cfg(test)]
pub(crate) use agents::shown_here;
#[cfg(test)]
use sikemux_view::inbox::{AgentShown, InboxKind};
#[cfg(test)]
use sikemux_wire::protocol::AgentStatus;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::path::PathBuf;

type Turned = HashMap<String, TurnState>;

const MAX_TURNS: usize = 512;
const TURNS_FILE: &str = "turns.json";
const MAX_TURN_RECORDINGS: usize = 8;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Problem {
    said: String,
    fault: Option<Fault>,
    kind: Option<FailureKind>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Turn {
    started_at: u64,
    ended_at: Option<u64>,
    problem: Option<Problem>,
    recordings: Vec<InboxRecording>,
    #[serde(skip)]
    handoff: Option<InboxHandoff>,
    committed: bool,
    left: Option<String>,
    work: Option<turn_state::Work>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked_at: Option<u64>,
    /// Incremented whenever cached handoff is invalidated so stale git reads are discarded.
    #[serde(skip)]
    let_go: u64,
    #[serde(skip)]
    rereading: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    told_left: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_by: Option<String>,
}

pub(crate) struct Turns {
    kept: Kept,
    turns: Mutex<HashMap<String, Turn>>,
    handoff_refreshing: Mutex<HashSet<String>>,
}

fn turn<'a>(turns: &'a mut HashMap<String, Turn>, agent_id: &str) -> &'a mut Turn {
    if turns.len() >= MAX_TURNS && !turns.contains_key(agent_id) {
        let oldest = turns
            .iter()
            .min_by_key(|(_, turn)| turn.ended_at.unwrap_or(turn.started_at))
            .map(|(agent_id, _)| agent_id.clone());
        if let Some(oldest) = oldest {
            turns.remove(&oldest);
        }
    }
    turns.entry(agent_id.to_owned()).or_default()
}

impl super::part::Part for Turns {
    fn flush(&self) {
        self.flush();
    }
}

impl Turns {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, TURNS_FILE);
        let turns = Mutex::new(kept.load());
        Self {
            kept,
            turns,
            handoff_refreshing: Mutex::default(),
        }
    }

    fn change<T>(&self, change: impl FnOnce(&mut HashMap<String, Turn>) -> T) -> T {
        let mut turns = self.turns.locked();
        let out = change(&mut turns);
        self.kept.save_soon(&*turns);
        out
    }

    pub(crate) fn started(&self, agent_id: &str) {
        self.change(|turns| {
            let earlier = turns.remove(agent_id).unwrap_or_default();
            *turn(turns, agent_id) = Turn {
                started_at: epoch_ms(),
                asked_at: earlier.asked_at,
                ..Turn::default()
            };
        });
    }

    pub(crate) fn current_turn_id(&self, agent_id: &str) -> String {
        let started_at = self
            .turns
            .locked()
            .get(agent_id)
            .map_or(0, |turn| turn.started_at);
        format!("turn-{started_at}")
    }

    pub(crate) fn asked(&self, agent_id: &str) {
        self.change(|turns| {
            if let Some(turn) = turns.get_mut(agent_id) {
                turn.asked_at = Some(turn.started_at);
            }
        });
    }

    pub(crate) fn worked_since(&self, agent_id: &str, since: u64) -> Option<WorkAt> {
        let turns = self.turns.locked();
        let turn = turns.get(agent_id)?;
        (turn.started_at >= since && turn.ended_at.is_some())
            .then(|| turn.work.as_ref().map(|work| work.changes))
            .flatten()
    }

    pub(crate) fn told_left(&self, agent_id: &str) -> bool {
        (self.turns.locked().get(agent_id)).is_some_and(|turn| turn.told_left)
    }

    pub(crate) fn tell_left(&self, agent_id: &str) {
        self.change(|turns| {
            if let Some(turn) = turns.get_mut(agent_id) {
                turn.told_left = true;
            }
        });
    }

    pub(crate) fn flush(&self) {
        self.kept.flush();
    }

    pub(crate) fn ended(&self, agent_id: &str, problem: Option<&str>, left: Option<String>) {
        self.change(|turns| {
            let turn = turn(turns, agent_id);
            turn.ended_at = Some(epoch_ms());
            turn.left = left;
            if problem.is_none() {
                turn.stop_by = None;
            }
            if let Some(said) = problem {
                match &mut turn.problem {
                    Some(problem) => said.clone_into(&mut problem.said),
                    None => {
                        turn.problem = Some(Problem {
                            said: said.to_owned(),
                            fault: None,
                            kind: None,
                        })
                    }
                }
            }
        });
    }

    /// Promotes a retrying fault to an account fault once prompt retry is no longer possible.
    pub(crate) fn not_retrying(&self, agent_id: &str) {
        self.change(|turns| {
            let problem = turns
                .get_mut(agent_id)
                .and_then(|turn| turn.problem.as_mut());
            if let Some(problem) = problem.filter(|problem| problem.fault == Some(Fault::Retrying))
            {
                problem.fault = Some(Fault::Account);
            }
        });
    }

    pub(crate) fn failed(
        &self,
        agent_id: &str,
        said: &str,
        fault: Fault,
        kind: Option<FailureKind>,
    ) {
        self.change(|turns| {
            turn(turns, agent_id).problem = Some(Problem {
                said: said.to_owned(),
                fault: Some(fault),
                kind,
            });
        });
    }

    /// The chat moved to another account, so what the one before refused no longer holds it.
    pub(crate) fn moved(&self, agent_id: &str) {
        self.change(|turns| {
            if let Some(turn) = turns.get_mut(agent_id) {
                turn.problem = None;
            }
        });
    }

    pub(crate) fn committed(&self, agent_id: &str) {
        self.change(|turns| {
            if let Some(turn) = turns.get_mut(agent_id) {
                turn.handoff = None;
                turn.let_go += 1;
                turn.committed = true;
            }
        });
    }

    /// Invalidates cached handoff after a late file edit and returns whether git work must be reread.
    pub(crate) fn wrote_after(&self, agent_id: &str) -> bool {
        self.change(|turns| {
            let Some(turn) = turns
                .get_mut(agent_id)
                .filter(|turn| turn.ended_at.is_some())
            else {
                return false;
            };
            turn.handoff = None;
            turn.let_go += 1;
            let uncommitted =
                (turn.work.as_ref()).is_some_and(|work| work.changes == WorkAt::Uncommitted);
            let read = !turn.rereading && !uncommitted;
            turn.rereading |= read;
            read
        })
    }

    pub(crate) fn rereading(&self, agent_id: &str) {
        if let Some(turn) = self.turns.locked().get_mut(agent_id) {
            turn.rereading = false;
        }
    }

    pub(crate) fn ending(&self, agent_id: &str) -> Option<turn_state::Ended> {
        let turns = self.turns.locked();
        let turn = turns.get(agent_id)?;
        Some(turn_state::Ended {
            at: turn.ended_at,
            started_at: turn.started_at,
            asked_at: turn.asked_at,
            left: turn.left.clone(),
            problem: (turn.problem.as_ref()).map(|problem| turn_state::Problem {
                said: problem.said.clone(),
                fault: problem.fault,
                kind: problem.kind,
            }),
            work: turn.work.clone(),
            stop_by: turn.stop_by.clone(),
        })
    }

    pub(crate) fn showing(&self, project: &str, covered: &[String]) -> Vec<(String, u64)> {
        (self.turns.locked().iter())
            .filter(|(_, turn)| {
                turn.work.as_ref().is_some_and(|work| {
                    work.can_try
                        && work.project == project
                        && work
                            .head
                            .as_ref()
                            .is_some_and(|head| covered.contains(head))
                })
            })
            .map(|(agent, turn)| (agent.clone(), turn.started_at))
            .collect()
    }

    pub(crate) fn changed_in_turn(&self, agent_id: &str) -> bool {
        (self.turns.locked().get(agent_id)).is_some_and(|turn| turn.committed)
    }

    pub(crate) fn let_go_count(&self, agent_id: &str) -> u64 {
        (self.turns.locked().get(agent_id)).map_or(0, |turn| turn.let_go)
    }

    /// Drops stale git reads whose `let_go` predates a newer commit or late file edit.
    pub(crate) fn keep_read_work(
        &self,
        agent_id: &str,
        work: turn_state::Work,
        let_go: u64,
    ) -> bool {
        self.change(|turns| match turns.get_mut(agent_id) {
            Some(turn) if turn.let_go == let_go => {
                let moved = turn.work.as_ref() != Some(&work);
                turn.work = Some(work);
                moved
            }
            _ => false,
        })
    }

    #[cfg(test)]
    pub(crate) fn keep_work(&self, agent_id: &str, work: turn_state::Work) -> bool {
        self.keep_read_work(agent_id, work, self.let_go_count(agent_id))
    }

    pub(crate) fn stopped(&self, agent_id: &str) {
        self.change(|turns| {
            if let Some(turn) = turns.get_mut(agent_id) {
                turn.ended_at = None;
            }
        });
    }

    pub(crate) fn stop_by(&self, agent_id: &str, by: &str) {
        self.change(|turns| turn(turns, agent_id).stop_by = Some(by.to_owned()));
    }

    pub(crate) fn stopped_by(&self, agent_id: &str) -> Option<String> {
        (self.turns.locked().get(agent_id)).and_then(|turn| turn.stop_by.clone())
    }

    pub(crate) fn may_start(&self, agent_id: &str) -> bool {
        let held = self.stopped_by(agent_id).is_some();
        if held {
            self.change(|turns| turn(turns, agent_id).stop_by = None);
        }
        held
    }

    fn snapshot(
        &self,
        agent_id: &str,
    ) -> Option<(Option<u64>, Option<Problem>, Vec<InboxRecording>)> {
        self.turns
            .locked()
            .get(agent_id)
            .map(|turn| (turn.ended_at, turn.problem.clone(), turn.recordings.clone()))
    }

    fn ended_between(&self, since: u64, until: Option<u64>) -> Vec<String> {
        let within = |at: u64| at >= since && until.is_none_or(|until| at <= until);
        self.turns
            .locked()
            .iter()
            .filter(|(_, turn)| turn.ended_at.is_some_and(within))
            .map(|(agent_id, _)| agent_id.clone())
            .collect()
    }
}

pub(crate) fn recorded(core: &Arc<Core>, agent_id: &str, answer: &Value) {
    let (Some(path), Some(seconds)) = (
        answer.get("path").and_then(Value::as_str),
        answer.get("seconds").and_then(Value::as_f64),
    ) else {
        return;
    };
    let chat = core.chats().get(agent_id);
    let recording = InboxRecording {
        path: path.to_owned(),
        seconds,
        at: epoch_ms(),
        feed: chat.as_ref().map(|chat| chat.feed.id().to_owned()),
        turn: chat.as_ref().and_then(|chat| chat.feed.turn_start()),
    };
    core.inbox().change(|turns| {
        let turn = turn(turns, agent_id);
        if turn.recordings.len() >= MAX_TURN_RECORDINGS {
            turn.recordings.remove(0);
        }
        turn.recordings.push(recording.clone());
    });
    board::attach_recording(core, agent_id, recording);
}
