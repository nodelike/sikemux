use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct DiagnosisParams {
    #[serde(default)]
    pub host: Option<String>,
}
