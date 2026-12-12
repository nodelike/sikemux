use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceStyleChange {
    pub on: Option<bool>,
    pub pack: Option<String>,
    pub shape: Option<String>,
    pub motion: Option<bool>,
}
