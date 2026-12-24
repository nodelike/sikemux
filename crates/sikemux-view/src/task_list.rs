use crate::teammates::Teammate;
use crate::workspace::PullChecks;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTasks {
    pub project: String,
    pub rows: Vec<TaskRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teammates: Vec<TeammateTask>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_by: Vec<SharedBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<TeammateAsks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<crate::work::WorkStreamView>,
}

impl ProjectTasks {
    /// Count of distinct items waiting on the person without double-counting linked `(Work, Ask)`
    /// pairs: every active ask in `ForYou` counts once, plus any `needs_you` work item whose
    /// blocking asks are not already represented by an open `ForYou` ask row.
    pub fn needs_you_count(&self) -> usize {
        let mut represented_asks: std::collections::HashSet<&str> =
            std::collections::HashSet::new();
        let mut represented_tasks: std::collections::HashSet<u64> =
            std::collections::HashSet::new();
        let mut count = 0usize;
        for row in &self.rows {
            if let TaskOf::Call { id } = &row.of {
                if row.section == TaskSection::ForYou {
                    count += 1;
                    represented_asks.insert(id.as_str());
                    if let Some(task_id) = row.task_id {
                        represented_tasks.insert(task_id);
                    }
                }
            }
        }
        for row in &self.rows {
            if let TaskOf::Task { id } = &row.of {
                if !row.needs_you {
                    continue;
                }
                let covered_by_task = represented_tasks.contains(id);
                let covered_by_ask = !row.ask_ids.is_empty()
                    && row
                        .ask_ids
                        .iter()
                        .all(|ask_id| represented_asks.contains(ask_id.as_str()));
                if !covered_by_task && !covered_by_ask {
                    count += 1;
                }
            }
        }
        count
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateTask {
    pub person: Teammate,
    pub heard: u64,
    #[serde(flatten)]
    pub row: TaskRow,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBy {
    pub org: String,
    pub name: String,
    pub people: Vec<Teammate>,
    pub can_ask: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateAsks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<AskingOff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped: Vec<Teammate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teammates: Vec<crate::teammates::TeammateTrust>,
    pub asks: Vec<TeammateAsk>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AskingOff {
    Stopped,
    Unpaid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateAsk {
    pub at: u64,
    pub by: Teammate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cli: Option<String>,
    pub task: u64,
    pub task_title: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub headline: String,
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_work_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revoked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskSection {
    ForYou,
    Finished,
    Moving,
    Standing,
    Queued,
    Dropped,
    Verified,
    Opened,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum TaskOf {
    Task { id: u64 },
    Call { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRow {
    pub of: TaskOf,
    pub section: TaskSection,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<TaskFact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<TaskHolder>,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<TaskDropped>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::proof::ProofBadge>,
    /// Linked board task number (set on `Task` rows and on `Call` rows linked to a board task).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// Optional work identifier linked to this row (e.g. `"#7"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    /// Open, non-snoozed ask IDs currently waiting on the person for this row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask_ids: Vec<String>,
    /// True when this row currently needs the person (derived from active, non-snoozed asks).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_you: bool,
    /// Whether this work is finite (default) or standing (continuous).
    #[serde(default, skip_serializing_if = "crate::work::WorkLifecycle::is_finite")]
    pub lifecycle: crate::work::WorkLifecycle,
    /// Hot rollup summary for Standing Works (absent on Finite Works without history).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<crate::work::StandingSummary>,
    /// Number of active triggers bound to this work.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub trigger_count: u32,
    /// Number of active playbook rules scoped to this work.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rule_count: u32,
    /// Number of pending rule graduation suggestions relevant to this work.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub suggested_rule_count: u32,
    /// Short, secret-scrubbed summary preview of the task's details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Short, secret-scrubbed completion outcome summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Optional org-defined free-form group label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Optional org-defined free-form stage label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Optional openable external URL (e.g. open pull request or ticket link).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskHolder {
    pub agent_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<crate::workspace::AgentFace>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum TaskFact {
    Landed {
        sha: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checks: Option<PullChecks>,
    },
    Pull {
        number: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checks: Option<PullChecks>,
    },
    Commits {
        count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checks: Option<PullChecks>,
    },
    NoCommits,
    NobodySince {
        at: u64,
    },
    Call {
        choices: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        page: bool,
        #[serde(default, skip_serializing_if = "is_zero")]
        pictures: u32,
    },
    LastRun {
        at: u64,
        outcome: crate::work::RunOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    NextRun {
        at: u64,
    },
    Paused {
        since: u64,
    },
    StandingStats {
        runs_30d: u32,
        auto_handled_30d: u32,
    },
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDropped {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_board: bool,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead: Option<String>,
}
