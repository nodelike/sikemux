use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct UpdateInstallParams {
    #[serde(default)]
    pub force: bool,
}

#[derive(Deserialize, Serialize)]
pub struct HostUpdatesParams {
    pub on: bool,
}
