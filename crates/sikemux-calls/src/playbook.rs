use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookParams {
    pub project: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraduateRuleParams {
    pub project: String,
    pub candidate_id: String,
    #[serde(default)]
    pub rule_text: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DismissGraduationParams {
    pub project: String,
    pub candidate_id: String,
}
