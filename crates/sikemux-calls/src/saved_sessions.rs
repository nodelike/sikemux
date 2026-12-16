use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentChat {
    pub recent: String,
    pub cwd: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentRenamed {
    pub recent: String,
    pub title: String,
    pub cwd: Option<PathBuf>,
}
