use serde::{Deserialize, Serialize};
use sikemux_view::work::WorkStreamItem;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheckExternalParams {
    pub project: String,
    pub work_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheckExternalResult {
    pub checked: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub triggered: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}
