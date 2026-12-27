use serde::{Deserialize, Serialize};

use crate::chat::FailureKind;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnState {
    pub state: TurnPhase,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<TurnWait>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<TurnCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<TurnDone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<TurnStopped>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<TurnFailed>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnPhase {
    Working,
    Waiting,
    NeedsYou,
    Done,
    Stopped,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnWait {
    pub kind: TurnWaitKind,
    pub what: String,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnWaitKind {
    Ci,
    Deploy,
    Agent,
    Timer,
    Process,
    Check,
    Watch,
    Line,
    InUse,
    Land,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCall {
    pub id: String,
    pub question: String,
    pub waiting_since: u64,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnDone {
    pub changes: WorkAt,
    pub checks: ChecksStand,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<NextStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::proof::ProofBadge>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkAt {
    None,
    Uncommitted,
    Committed,
    Landed,
    Staged,
    Shipped,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChecksStand {
    Pass,
    Failed,
    NotChecked,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextStep {
    pub step: TurnStep,
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnStep {
    Commit,
    Push,
    DeployStaging,
    ShipProduction,
    RollBack,
    TryIt,
    CarryOn,
    Undo,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStopped {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnFailed {
    pub why: FailureKind,
    /// What the provider holds the account for, when `why` is the account's payment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<AccountHold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub can: Vec<Remedy>,
}

/// Why a provider refuses an account until the person sorts it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountHold {
    Unpaid,
    Verification,
    License,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Remedy {
    OtherAccount,
    Retry,
    Reconnect,
    SignIn,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Landed {
    Committed,
    Pushed,
    Merged,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LandedMeans {
    pub means: Landed,
    pub chosen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<LandingHistory>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LandingHistory {
    pub means: Landed,
    pub count: u32,
    pub of: u32,
    pub branch: String,
}
