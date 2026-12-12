use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DigestParams {
    pub since: Option<u64>,
    pub project: Option<String>,
}
