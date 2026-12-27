use serde::{Deserialize, Serialize};
use sikemux_view::model_providers::AnthropicApi;
use sikemux_view::model_providers::Helper;
use sikemux_view::model_providers::KeySpec;
use sikemux_view::model_providers::Kind;
use sikemux_view::model_providers::LocalRunnerMeta;
use sikemux_view::model_providers::ProviderOrg;
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
pub struct Choices {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub defaults: BTreeMap<String, String>,
    pub facts: BTreeMap<String, ModelFacts>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFacts {
    pub context: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    pub tool_call: bool,
}

#[derive(Serialize, Deserialize)]
pub struct ProviderParams {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutesParams {
    pub agent: String,
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoute {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<ProviderOrg>,
    pub local: bool,
    pub models: Vec<String>,
    pub facts: BTreeMap<String, ModelFacts>,
    pub works: BTreeMap<String, bool>,
}

#[derive(Serialize, Deserialize)]
pub struct CheckParams {
    pub id: String,
    pub model: String,
}

#[derive(Serialize, Deserialize)]
pub struct HelperParams {
    pub helper: Option<Helper>,
}

#[derive(Serialize, Deserialize)]
pub struct ConnectParams {
    pub id: String,
    pub key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entered {
    pub base_url: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub has_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known_id: Option<String>,
    pub speaks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs_with: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub works: bool,
    pub at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProvider {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub sign_up_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<KeySpec>,
    pub openai: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic: Option<AnthropicApi>,
    #[serde(default)]
    pub custom: bool,
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<ProviderOrg>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    pub agents: Vec<String>,
    pub runs_with: Option<String>,
    pub speaks: Vec<String>,
    pub checks: BTreeMap<String, Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_meta: Option<LocalRunnerMeta>,
    #[serde(flatten)]
    pub choices: Choices,
}
