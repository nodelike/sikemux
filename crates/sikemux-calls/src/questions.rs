use serde::{Deserialize, Serialize};
use sikemux_wire::protocol::ChatContext;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerParams {
    pub id: String,
    #[serde(default)]
    pub answer: Option<String>,
    /// Files attached to `answer`, by where the host keeps them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// What was sent with `answer`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<ChatContext>,
    #[serde(default)]
    pub choice: Option<usize>,
    /// The choices picked on a question that takes several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<usize>>,
    /// The assumption the agent went on is right.
    #[serde(default)]
    pub fine: bool,
    /// When a teammate answered a forwarded ask, their display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct AnswersParams {
    pub answers: Vec<AnswerParams>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeoverTabClosedParams {
    pub agent_id: String,
    pub tab_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandBrowserTabParams {
    pub agent_id: String,
    pub tab_id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_agent_id: Option<String>,
}
