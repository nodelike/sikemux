use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct ShowFiles {
    pub paths: Vec<String>,
}
