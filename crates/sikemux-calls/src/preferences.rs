use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct WorktreeDefaultParams {
    pub project: String,
    pub on: bool,
}
