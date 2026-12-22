use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenForm {
    pub method: String,
    pub lede: String,
    pub fields: Vec<FormField>,
    #[serde(default)]
    pub token_page: Option<String>,
    #[serde(default)]
    pub token_page_label: Option<String>,
    #[serde(default)]
    pub default_server: Option<String>,
    #[serde(default)]
    pub checks: Vec<FormCheck>,
    #[serde(default)]
    pub other_way: Option<OtherWay>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormField {
    pub name: String,
    pub label: String,
    pub placeholder: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub exact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormCheck {
    pub name: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtherWay {
    pub method: String,
    pub offer: String,
    pub back: String,
    pub fields: Vec<FormField>,
}

impl TokenForm {
    pub fn way(&self, other: bool) -> (&str, &[FormField]) {
        match self.other_way.as_ref().filter(|_| other) {
            Some(way) => (&way.method, &way.fields),
            None => (&self.method, &self.fields),
        }
    }

    pub fn token_page_label(&self) -> &str {
        self.token_page_label.as_deref().unwrap_or("Create a token")
    }

    pub fn token_page(&self, server: &str) -> Option<String> {
        let server = server.trim().trim_start_matches("https://");
        let server = server.split('/').next().unwrap_or_default();
        let server = match server {
            "" => self.default_server.as_deref().unwrap_or_default(),
            typed => typed,
        };
        Some(self.token_page.as_ref()?.replace("{server}", server))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteTrustLevel {
    ReadOnly,
    #[default]
    ConfirmWrites,
    Trusted,
}

/// Which Space owns a Remote MCP connector account: the user's personal Home Space or a specific
/// Organization Space identified by opaque org id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteSpaceScope {
    #[default]
    Home,
    Org {
        #[serde(rename = "orgId")]
        org_id: String,
    },
}

impl RemoteSpaceScope {
    pub fn is_home(&self) -> bool {
        matches!(self, Self::Home)
    }

    pub fn org_id(&self) -> Option<&str> {
        match self {
            Self::Home => None,
            Self::Org { org_id } => Some(org_id.as_str()),
        }
    }

    pub fn matches_org(&self, expected_org_id: &str) -> bool {
        self.org_id() == Some(expected_org_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteConnectorInfo {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    pub category: String,
    pub summary: String,
    #[serde(default)]
    pub custom: bool,
    #[serde(default)]
    pub trust: RemoteTrustLevel,
    #[serde(default)]
    pub tool_count: usize,
    #[serde(default)]
    pub drift_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drifted_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    #[serde(default)]
    pub icon_needs_plate: bool,
    #[serde(default)]
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "RemoteSpaceScope::is_home")]
    pub space_scope: RemoteSpaceScope,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_byo_client: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub signed_in: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default)]
    pub browser_sign_in: bool,
    #[serde(default)]
    pub sign_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_form: Option<TokenForm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_mcp: Option<RemoteConnectorInfo>,
}
