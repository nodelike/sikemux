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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinedOrg {
    pub id: String,
    pub name: String,
}
