use crate::hosts::LinkedHost;
use serde::{Deserialize, Serialize};
use sikemux_wire::protocol::DeviceAccess;
use sikemux_wire::protocol::DeviceInfo;
use sikemux_wire::protocol::PendingDevice;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalSetting {
    pub require_approval: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TailnetOnlySetting {
    pub tailnet_only: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePairing {
    pub pending: Vec<PendingDevice>,
    pub devices: Vec<DeviceInfo>,
    pub links: Vec<LinkedHost>,
    pub pending_links: Vec<PendingDevice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdmittedBy {
    Ticket,
    Person,
    SignIn,
    ThisHost,
    Unsaid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Admission {
    pub key: String,
    pub name: String,
    pub platform: String,
    pub host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    pub at: u64,
    pub how: AdmittedBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub told_with: Vec<String>,
}

#[derive(Deserialize)]
pub struct PairingAnswer {
    pub id: String,
    pub allow: bool,
    pub access: DeviceAccess,
}

#[derive(Deserialize)]
pub struct DeviceChange {
    pub id: String,
    #[serde(default)]
    pub access: Option<DeviceAccess>,
}
