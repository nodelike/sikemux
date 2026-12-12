use serde::{Deserialize, Serialize};
use sikemux_view::memory::{MemoryCheck, Store};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryUpdateParams {
    pub project: String,
    pub id: u64,
    pub text: Option<String>,
    pub wrong: Option<String>,
    #[serde(default)]
    pub retire: bool,
    pub about: Option<Vec<String>>,
    pub check: Option<MemoryCheck>,
    #[serde(default)]
    pub drop_check: bool,
    pub goal: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<Store>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_now: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_child: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryParams {
    pub project: String,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NewMemory {
    Rule {
        text: String,
        goal: Option<u64>,
        sensitive: bool,
        #[serde(default)]
        store: Store,
        #[serde(default)]
        pinned: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supersedes: Option<u64>,
    },
    Knowledge {
        text: String,
        about: Vec<String>,
        sensitive: bool,
        check: Option<MemoryCheck>,
        #[serde(default)]
        store: Store,
        #[serde(default)]
        pinned: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supersedes: Option<u64>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryAddParams {
    pub project: String,
    pub entry: NewMemory,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCheckStaleParams {
    pub project: String,
    pub id: u64,
    #[serde(default)]
    pub verify: bool,
}
