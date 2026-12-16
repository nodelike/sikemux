use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "camelCase")]
pub enum Step {
    SetupStarted,
    AgentReady { agent: String },
    SetupFinished { skipped: bool },
    FirstMessage,
    SecondDay,
    StarAsked,
    StarOpened,
}

impl Step {
    pub fn event(&self) -> &'static str {
        match self {
            Step::SetupStarted => "setup_started",
            Step::AgentReady { .. } => "agent_ready",
            Step::SetupFinished { .. } => "setup_finished",
            Step::FirstMessage => "first_message",
            Step::SecondDay => "second_day",
            Step::StarAsked => "star_asked",
            Step::StarOpened => "star_opened",
        }
    }

    pub fn bit(&self) -> u8 {
        1 << match self {
            Step::SetupStarted => 0,
            Step::AgentReady { .. } => 1,
            Step::SetupFinished { .. } => 2,
            Step::FirstMessage => 3,
            Step::SecondDay => 4,
            Step::StarAsked => 5,
            Step::StarOpened => 6,
        }
    }

    pub fn properties(&self) -> Value {
        match self {
            Step::AgentReady { agent } => json!({ "agent": agent }),
            Step::SetupFinished { skipped } => json!({ "skipped": skipped }),
            _ => json!({}),
        }
    }
}
