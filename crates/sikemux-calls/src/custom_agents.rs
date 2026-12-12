use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct RemoveParams {
    pub kind: String,
}
