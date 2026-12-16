use serde::{Deserialize, Serialize};
use sikemux_view::chat::DraftExtra;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<DraftExtra>,
    #[serde(default)]
    pub rev: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct DraftsParams {
    pub keys: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
pub struct SetDraftParams {
    pub key: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<DraftExtra>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}
