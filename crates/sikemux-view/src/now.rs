use serde::{Deserialize, Serialize};

use crate::chat::FailureKind;
use crate::goals::DeskPage;
use crate::turn::{AccountHold, ChecksStand, TurnWaitKind};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNow {
    pub project: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<NowRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<NowRelease>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<NowClosed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<NowAsk>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowAsk {
    pub id: u64,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: u32,
    pub stand: AskStand,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    pub to: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<DeskPage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskSaid {
    pub at: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<AskCall>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskCall {
    pub asker: String,
    pub question: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AskStand {
    Nobody,
    Working {
        agents: Vec<String>,
    },
    OnBranch,
    InYourBuild,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NowGroup {
    WaitingOnYou,
    ReadyToLook,
    Moving,
    NotSure,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowRow {
    pub agent: String,
    pub group: NowGroup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    pub fact: NowFact,
    pub since: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NowFact {
    Asks {
        count: u32,
    },
    Failed {
        why: FailureKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold: Option<AccountHold>,
    },
    Stopped,
    Working {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
    },
    Waiting {
        on: TurnWaitKind,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        what: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_ms: Option<u64>,
    },
    Work {
        at: FixAt,
        checks: ChecksStand,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
    Answered,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FixAt {
    Uncommitted,
    Committed,
    Landed,
    Released,
    Running,
    Staged,
    Shipped,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowRelease {
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tagged_at: Option<u64>,
    pub since_tag: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci: Option<CiStand>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub releasing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CiStand {
    Passed,
    Running,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowClosed {
    pub agent: String,
    pub name: String,
    pub at: u64,
    pub why: ClosedWhy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<FixAt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClosedWhy {
    Landed,
    NothingChanged,
    ByAgent,
    ByPerson,
    #[serde(other)]
    Unknown,
}
