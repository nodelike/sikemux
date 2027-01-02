use serde::{Deserialize, Serialize};

// phone-compat: 0.2.4
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestMessageParams {
    pub agent_id: String,
    pub id: String,
}
