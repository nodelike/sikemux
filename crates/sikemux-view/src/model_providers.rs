use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Api,
    Plan,
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProviderOrg {
    pub id: String,
    pub name: String,
}

pub const ORG_ROUTE: &str = "org-";

impl ProviderOrg {
    /// The catalogue provider an org's `route` runs on.
    pub fn provider_in<'a>(&self, route: &'a str) -> &'a str {
        route
            .strip_prefix(&format!("{ORG_ROUTE}{}-", self.id))
            .unwrap_or(route)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeySpec {
    /// Every name an agent looks for this key under.
    pub env: Vec<String>,
    /// Answers 401 or 403 to a key the provider does not know. Google answers 400, saying
    /// to pass a valid API key.
    pub check: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnthropicApi {
    pub url: String,
    pub auth: AnthropicAuth,
}

/// How the Anthropic-compatible API wants the key: Claude Code sends
/// `ANTHROPIC_AUTH_TOKEN` as a bearer token and `ANTHROPIC_API_KEY` as `x-api-key`.
#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub enum AnthropicAuth {
    Bearer,
    XApiKey,
}

/// What helpers run on: workers started without a model named, and Claude
/// Code's own subagents when the chat runs where the helpers do.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Helper {
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Helper {
    pub fn subagent_model(&self, agent: &str, provider: Option<&str>) -> Option<&str> {
        (agent == "claude" && self.agent == agent && self.provider.as_deref() == provider)
            .then_some(self.model.as_deref())
            .flatten()
    }
}
