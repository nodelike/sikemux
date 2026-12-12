use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionChoice {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestionState {
    Lead,
    Open,
    Assumed,
    Answered,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuestion {
    pub id: String,
    pub agent_id: String,
    pub name: String,
    pub cli: String,
    pub project: String,
    pub asked: String,
    pub text: String,
    pub header: Option<String>,
    pub choices: Vec<QuestionChoice>,
    pub multi: bool,
    pub blocked: bool,
    pub assumption: Option<String>,
    pub at: u64,
    pub state: QuestionState,
    pub via_note: Option<String>,
    pub answer: Option<String>,
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub production: bool,
}
