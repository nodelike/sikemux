#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnScreenParams {
    pub agent_ids: Vec<String>,
    pub focused: bool,
}
