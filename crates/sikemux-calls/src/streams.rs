use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct StreamParams {
    pub stream: Option<u64>,
}
