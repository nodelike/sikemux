use serde::{Deserialize, Serialize};
use sikemux_wire::protocol::DeviceAccess;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Via {
    Mcp,
    Cli,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideClient {
    pub id: String,
    pub name: String,
    pub via: Via,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
    pub access: DeviceAccess,
    pub approved_at: u64,
    pub expires_at: u64,
    #[serde(default)]
    pub last_used: Option<u64>,
    #[serde(skip_serializing)]
    #[serde(default)]
    pub token_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideWaiting {
    pub id: String,
    pub name: String,
    pub via: Via,
    pub redirect: Option<String>,
    pub check: String,
    pub expires_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideView {
    pub url: Option<String>,
    pub error: Option<String>,
    pub waiting: Vec<OutsideWaiting>,
    pub clients: Vec<OutsideClient>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideAnswer {
    pub id: String,
    pub allow: bool,
    pub access: DeviceAccess,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideChange {
    pub id: String,
    #[serde(default)]
    pub access: Option<DeviceAccess>,
}
