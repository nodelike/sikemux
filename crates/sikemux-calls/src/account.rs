use serde::{Deserialize, Serialize};

#[derive(serde::Deserialize, serde::Serialize)]
pub struct DeviceParams {
    pub key: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct AccountPictureParams {
    pub hash: String,
}

#[derive(Serialize, Deserialize)]
pub struct OrgLogoParams {
    pub logo: String,
}

#[derive(Serialize, Deserialize)]
pub struct SignInPage {
    pub url: String,
}

#[derive(Serialize, Deserialize)]
pub struct SignInCode {
    pub url: String,
    pub code: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatFoldLink {
    #[serde(default)]
    pub id: String,
    pub url: String,
    pub expires_at: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinOrgParams {
    pub token: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinedOrg {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountServerInfo {
    pub api_url: String,
    pub default_api_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ca_certs: Option<String>,
    #[serde(default)]
    pub env_locked: bool,
    #[serde(default)]
    pub ca_env_locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_approval_reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountServerSetParams {
    /// Custom API origin (`https://...`), or `None`/empty to reset to default.
    #[serde(default)]
    pub api_url: Option<String>,
    /// Optional path to an enterprise PEM CA bundle, or `None`/empty to clear.
    #[serde(default)]
    pub extra_ca_certs: Option<String>,
}
