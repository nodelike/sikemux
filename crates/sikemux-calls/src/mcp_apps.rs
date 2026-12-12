use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpApp {
    pub server: String,
    pub tool: Value,
    pub html: String,
    pub prefers_border: bool,
    pub input: Value,
    pub result: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppParams {
    pub agent_id: String,
    pub id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppRequestParams {
    pub agent_id: String,
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}
