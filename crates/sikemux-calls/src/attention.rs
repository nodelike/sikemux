use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlushDeckParams {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub accept_picks: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlushDeckResult {
    pub released: u32,
    pub accepted: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseBundleParams {
    pub id: String,
    #[serde(default)]
    pub discard: bool,
}
