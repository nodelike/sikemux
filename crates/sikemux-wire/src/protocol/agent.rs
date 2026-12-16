use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum AgentGroup {
    Blocked,
    Working,
    Done,
    #[default]
    Idle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentStatus {
    Blocked,
    Working,
    Done,
    #[default]
    Idle,
    Asleep,
    Stopped,
    Starting,
}

impl AgentStatus {
    pub fn group(self) -> AgentGroup {
        match self {
            AgentStatus::Blocked => AgentGroup::Blocked,
            AgentStatus::Working => AgentGroup::Working,
            AgentStatus::Done => AgentGroup::Done,
            AgentStatus::Idle
            | AgentStatus::Asleep
            | AgentStatus::Stopped
            | AgentStatus::Starting => AgentGroup::Idle,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum AgentState {
    #[default]
    Unknown,
    Idle,
    Working,
    Blocked,
    Stopped,
}

impl AgentState {
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => AgentState::Idle,
            2 => AgentState::Working,
            3 => AgentState::Blocked,
            4 => AgentState::Stopped,
            _ => AgentState::Unknown,
        }
    }

    pub fn busy(self) -> bool {
        matches!(self, AgentState::Working | AgentState::Blocked)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStateEvent {
    pub agent_id: String,
    pub state: AgentState,
    pub sequence: u64,
    pub source: String,
    pub confidence: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
}
