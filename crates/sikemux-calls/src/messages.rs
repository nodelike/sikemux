use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageKind {
    Message,
    /// How a worker's turn ended, sent to its lead.
    Report,
    Question,
    Answer,
    /// A note from Sikemux itself, such as two agents changing the same lines.
    Notice,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessagesParams {
    pub project: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageOutcome {
    /// Taken into the turn the agent was working on.
    Steered,
    /// Started a turn of the agent's.
    NewTurn,
    /// Typed into a terminal agent's prompt, not yet seen taken.
    Typed,
    /// Waits for the agent to be free.
    Waiting,
    /// Reached the agent after waiting, or a terminal agent took it.
    Delivered,
    /// The agent did not take it, so it waits again.
    Returned,
    /// The same text went to the same agent a moment before.
    Repeat,
    Refused,
    /// Dropped unread: its agent closed, or it was withdrawn.
    Dropped,
}
