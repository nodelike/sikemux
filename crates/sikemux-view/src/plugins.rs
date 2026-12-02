//! A plugin as clients see it: how it is listed and how a person signs in to it.

use serde::{Deserialize, Serialize};

/// The form a person signs in to the plugin's service with by pasting a token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenForm {
    /// What the form calls with what was typed, under each field's name.
    pub method: String,
    /// What signing in brings, said above the form.
    pub lede: String,
    pub fields: Vec<FormField>,
    /// Where a token is made, `{server}` standing for the server typed in the
    /// `host` field, or `default_server` while it is empty.
    #[serde(default)]
    pub token_page: Option<String>,
    /// What the link to `token_page` says, when the service makes something other than a token.
    #[serde(default)]
    pub token_page_label: Option<String>,
    #[serde(default)]
    pub default_server: Option<String>,
    /// Boxes to tick, sent as true or false under each one's name whichever way is used.
    #[serde(default)]
    pub checks: Vec<FormCheck>,
    /// A second way in beside the token, such as a password.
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
    /// Sent just as typed, spaces at its ends included, as a password must be.
    #[serde(default)]
    pub exact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormCheck {
    pub name: String,
    pub label: String,
}

/// A form's second way in. A field named as one of the form's own keeps what was typed in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtherWay {
    pub method: String,
    /// The link that switches to this way.
    pub offer: String,
    /// The link that switches back.
    pub back: String,
    pub fields: Vec<FormField>,
}

impl TokenForm {
    /// The method to call and the fields to show, for the second way in or the first.
    pub fn way(&self, other: bool) -> (&str, &[FormField]) {
        match self.other_way.as_ref().filter(|_| other) {
            Some(way) => (&way.method, &way.fields),
            None => (&self.method, &self.fields),
        }
    }

    /// What the link to where a token is made says.
    pub fn token_page_label(&self) -> &str {
        self.token_page_label.as_deref().unwrap_or("Create a token")
    }

    /// Where a token is made for the server typed in, if the service says.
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Whether its sign-in works; none for a plugin with no sign-in, or one
    /// switched off.
    pub signed_in: Option<bool>,
    /// Who is signed in, as its status names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in_as: Option<String>,
    /// Why its sign-in does not work, as the service said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// It can be signed in to through the browser in this build.
    #[serde(default)]
    pub browser_sign_in: bool,
    /// It can be signed out of.
    #[serde(default)]
    pub sign_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_form: Option<TokenForm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_mcp: Option<RemoteConnectorInfo>,
}
