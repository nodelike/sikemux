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

/// Where the browser goes to sign in.
#[derive(Serialize, Deserialize)]
pub struct SignInPage {
    pub url: String,
}

/// What a host with no browser shows its person: the code they enter on a device
/// already signed in, and where.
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
