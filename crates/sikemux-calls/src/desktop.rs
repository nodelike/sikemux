use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct DesktopActionParams {
    pub agent: String,
    pub project: String,
    pub what: String,
    pub origin: String,
    pub title: String,
}
