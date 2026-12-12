use serde::{Deserialize, Serialize};

use crate::memory::Learned;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Gate {
    Built,
    LooksRight,
    Landed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Passed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub id: u64,
    pub gate: Gate,
    pub at: u64,
    pub agent: Option<String>,
    pub verdict: Option<Verdict>,
    pub proof: Proof,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub assertions: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Proof {
    Picture {
        path: String,
        seconds: Option<f64>,
        feed: Option<String>,
        turn: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opened: Option<String>,
    },
    Diff {
        base: String,
        head: String,
        files: Vec<String>,
        added: u64,
        removed: u64,
    },
    Numbers {
        measures: Vec<Measure>,
    },
    Run {
        command: String,
        sha: Option<String>,
        output: String,
    },
    Timeline {
        moments: Vec<Moment>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Measure {
    pub label: String,
    pub before: Option<String>,
    pub after: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Moment {
    pub at: u64,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Slip {
    CheckFailed { ci: bool, rerunning: bool },
    NewSlice,
    NewCommit,
    OnCard { card: u64 },
    OnPerson,
    NoOwner,
    TakingLonger,
}

impl Slip {
    pub fn words(self) -> String {
        match self {
            Self::CheckFailed { ci, rerunning } => {
                let check = if ci { "CI" } else { "the check" };
                let then = if rerunning { ", re-running" } else { "" };
                format!("{check} failed{then}")
            }
            Self::NewSlice => "a slice was added".to_owned(),
            Self::NewCommit => "a new commit needs checking again".to_owned(),
            Self::OnCard { card } => format!("waiting on #{card}"),
            Self::OnPerson => "waiting on you".to_owned(),
            Self::NoOwner => "a slice has no owner".to_owned(),
            Self::TakingLonger => "taking longer than it has before".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SliceState {
    Done,
    Failed,
    NeedsYou,
    #[default]
    Waiting,
    Moving,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<u64>,
    pub text: String,
    pub why: Option<String>,
    pub learned: Learned,
    pub was: Option<String>,
    pub retired: Option<Learned>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchored_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchored_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<crate::memory::Stale>,
}

impl Decision {
    pub fn says(&self) -> String {
        match &self.asked {
            Some(asked) => format!("{asked} → {}", self.text),
            None => self.text.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRule {
    pub id: u64,
    pub text: String,
    pub learned: Learned,
    pub was: Option<String>,
    pub retired: Option<Learned>,
}
