use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
pub struct DiagramParams {
    pub key: String,
    #[serde(default)]
    pub layout: Option<Value>,
}

#[derive(Serialize, Deserialize)]
pub struct DiagramLayout {
    pub layout: Option<Value>,
}
