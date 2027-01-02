//! Where agents get models besides their makers' own accounts: pay-per-token
//! APIs, coding plans and runners on this computer. The catalogue in
//! `model-providers.json` holds how each provider is reached, and models.dev
//! what its models are; the keys the person connected stay in the Keychain.
//! An agent routed to a provider reaches it through the core's model proxy and
//! never holds the key.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
pub use sikemux_view::model_providers::{
    AnthropicApi, AnthropicAuth, Helper, KeySpec, Kind, ProviderOrg, ORG_ROUTE,
};

use super::model_feed::{Cost, Feed, Model, Snapshot};
use crate::agent_catalog::{self, ProviderUse, RoutedApi, AGENTS};

/// A development build keeps entries of its own, so it never spends or replaces the
/// installed app's sign-in.
#[cfg(not(test))]
pub const KEY_SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-model-provider-dev"
} else {
    "sikemux-model-provider"
};
/// Tests keep to an entry of their own, so they never replace or delete a real key.
#[cfg(test)]
pub const KEY_SERVICE: &str = "sikemux-model-provider-test";

/// A key to keep in memory as it was given: a 1Password reference is read when first used instead.
fn own_value(key: String) -> Option<String> {
    (!sikemux_keychain::reference::is_reference(&key)).then_some(key)
}

/// Begins a provider's id as the agents that speak chat completions know it.
const AGENT_ID_PREFIX: &str = "sikemux-";

/// Carries the key of a provider the person added, the only one a launch runs on.
pub const CUSTOM_KEY_ENV: &str = "SIKEMUX_MODEL_PROVIDER_KEY";

/// Stand in a launch for the model proxy's address and the agent's token, which change with
/// every start of its agent and so are filled in only as it starts.
pub const MODEL_PROXY_SLOT: &str = "http://sikemux-model-proxy.invalid";
pub const MODEL_TOKEN_SLOT: &str = "sikemux-model-token";

/// Carries the token of an agent that lists several connected providers, so none of its
/// built-in providers mistakes the token for a key of its own.
pub(crate) const MODEL_TOKEN_ENV: &str = "SIKEMUX_MODEL_TOKEN";

/// Names the providers a Pi or OMP run registers, as a JSON list, for the extension it is handed.
pub(crate) const MODEL_PROVIDERS_ENV: &str = "SIKEMUX_MODEL_PROVIDERS";

/// Registers the providers [`MODEL_PROVIDERS_ENV`] names for this run only, so the
/// person's own OMP settings, sign-ins and models stay as they are.
pub(crate) const OMP_EXTENSION: &str = "export default function (pi) {
  const providers = process.env.SIKEMUX_MODEL_PROVIDERS;
  if (providers) {
    for (const { id, ...config } of JSON.parse(providers)) {
      pi.registerProvider(id, config);
    }
  }
}
";

/// Keeps the list an agent is told of within what one environment variable can hold on Linux.
const MAX_LISTED_MODELS: usize = 100;

/// How long a local runner discovery snapshot stays fresh before hot paths trigger a
/// non-blocking background refresh.
const LOCAL_PROBE_TTL: Duration = Duration::from_secs(30);

/// Default context window reported to chat harnesses when a local model is absent from models.dev.
const DEFAULT_LOCAL_CONTEXT_WINDOW: u64 = 128_000;

/// The agents Sikemux can point at a provider in place of their makers'
/// accounts, the one a provider runs with first.
pub fn routed_agents() -> impl Iterator<Item = &'static str> {
    let mut routed: Vec<_> = AGENTS
        .iter()
        .filter_map(|agent| Some((agent.routed.as_ref()?.rank, agent.kind)))
        .collect();
    routed.sort_unstable();
    routed.into_iter().map(|(_, kind)| kind)
}

fn routed_parts(model: &str) -> Option<(&str, &str)> {
    let (provider, rest) = model.split_once('/')?;
    let id = provider
        .strip_prefix(AGENT_ID_PREFIX)
        .filter(|id| !id.is_empty())?;
    (!rest.is_empty()).then_some((id, rest))
}

/// An agent's model id that reaches a provider Sikemux routed it to, not one of its own.
/// The provider id in a model OMP or OpenCode names `sikemux-<id>/<model>`.
pub fn routed_id(model: &str) -> Option<&str> {
    routed_parts(model).map(|(id, _)| id)
}

/// The provider id as agents speaking OpenAI chat completions know a Sikemux-routed provider.
pub fn agent_provider_id(id: &str) -> String {
    format!("{AGENT_ID_PREFIX}{id}")
}

/// The model name without Sikemux's `sikemux-<id>/` routing prefix, when it carries one.
pub fn unrouted_model(model: &str) -> &str {
    routed_parts(model).map_or(model, |(_, rest)| rest)
}

pub fn routed_model(model: &str) -> bool {
    model.starts_with(AGENT_ID_PREFIX)
}

fn routed_api(agent: &str) -> Option<RoutedApi> {
    Some(agent_catalog::agent(agent)?.routed.as_ref()?.api)
}

/// Whether `agent` names its models apart from the provider it is routed to, so it picks
/// them itself: `agy` on Google's Gemini API.
pub fn picks_own_models(agent: &str) -> bool {
    routed_api(agent) == Some(RoutedApi::Gemini)
}

/// A provider an agent that speaks chat completions is pointed at.
pub struct ChatRoute<'a> {
    /// The provider's id as the agent knows it, apart from any provider of its own.
    pub id: String,
    pub label: &'a str,
    pub base_url: &'a str,
    /// The variable the agent reads its token, or a local runner's stand-in, from.
    pub(crate) key_name: &'a str,
    /// The model as the provider's API names it.
    pub model: &'a str,
    /// The model as the agent names it.
    pub agent_model: String,
    /// Whether the model reads pictures.
    pub images: bool,
    /// What models.dev says of the model: under this provider, else under any that serves it.
    pub about: Option<&'a Model>,
    /// The model's price at this provider, when models.dev lists it there.
    pub cost: Option<Cost>,
    /// Where the extension that tells OMP of the provider is kept.
    pub(crate) omp_extension: &'a Path,
}

/// One model listed beside an agent's own, from models.dev or a discovered local runner.
pub struct ListedModel<'a> {
    pub id: String,
    pub about: Option<&'a Model>,
    pub cost: Option<Cost>,
    pub discovered: Option<&'a DiscoveredModelFacts>,
}

/// Model metadata advertised by a local discovery manifest or probe, enriching `/v1/models`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscoveredModelFacts {
    pub display_name: Option<String>,
    pub fingerprint: Option<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub reasoning: Option<bool>,
}

/// Snapshot of local runners discovered by `LocalModelWatcher`.
#[derive(Default)]
pub struct LocalDiscoveryUpdate {
    pub providers: Vec<Arc<Provider>>,
    pub keys: HashMap<String, String>,
    pub models: BTreeMap<String, Vec<String>>,
    pub model_facts: BTreeMap<String, BTreeMap<String, DiscoveredModelFacts>>,
}

/// A connected provider an agent lists beside its own, reached through the model proxy.
pub struct ListedProvider<'a> {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub models: Vec<ListedModel<'a>>,
}

impl ListedProvider<'_> {
    pub fn input(model: Option<&Model>) -> &'static [&'static str] {
        Self::input_with_facts(model, None)
    }

    pub fn input_with_facts(
        model: Option<&Model>,
        facts: Option<&DiscoveredModelFacts>,
    ) -> &'static [&'static str] {
        let images = facts
            .and_then(|facts| facts.vision)
            .or_else(|| model.and_then(|model| model.images))
            .unwrap_or(true);
        if images {
            &["text", "image"]
        } else {
            &["text"]
        }
    }

    /// As the extensions Pi and OMP are handed register it.
    pub fn registered(&self) -> serde_json::Value {
        let models: Vec<_> = self
            .models
            .iter()
            .map(|model| {
                registered_model_json_with_facts(
                    &model.id,
                    Self::input_with_facts(model.about, model.discovered),
                    model.about,
                    model.cost,
                    model.discovered,
                )
            })
            .collect();
        serde_json::json!({
            "id": self.id,
            "name": self.label,
            "baseUrl": self.base_url,
            "apiKey": MODEL_TOKEN_ENV,
            "api": "openai-completions",
            "models": models,
        })
    }
}

pub(crate) fn registered_model_json(
    id: &str,
    input: &[&str],
    about: Option<&Model>,
    cost: Option<Cost>,
) -> serde_json::Value {
    registered_model_json_with_facts(id, input, about, cost, None)
}

pub(crate) fn registered_model_json_with_facts(
    id: &str,
    input: &[&str],
    about: Option<&Model>,
    cost: Option<Cost>,
    facts: Option<&DiscoveredModelFacts>,
) -> serde_json::Value {
    let cost = cost.unwrap_or_default();
    let context_window = facts
        .and_then(|facts| facts.context_window)
        .filter(|&context| context > 0)
        .or_else(|| {
            about
                .map(|model| model.limit.context)
                .filter(|&context| context > 0)
        })
        .unwrap_or(DEFAULT_LOCAL_CONTEXT_WINDOW);
    let max_tokens = facts
        .and_then(|facts| facts.max_output_tokens)
        .filter(|&max_tokens| max_tokens > 0)
        .unwrap_or(LISTED_MAX_OUTPUT_TOKENS);
    let reasoning = facts
        .and_then(|facts| facts.reasoning)
        .unwrap_or_else(|| about.is_some_and(|model| model.reasoning));
    let mut entry = serde_json::json!({
        "id": id,
        "name": facts.and_then(|facts| facts.display_name.as_deref()).unwrap_or(id),
        "reasoning": reasoning,
        "input": input,
        "cost": {
            "input": cost.input.unwrap_or_default(),
            "output": cost.output.unwrap_or_default(),
            "cacheRead": cost.cache_read.unwrap_or_default(),
            "cacheWrite": cost.cache_write.unwrap_or_default(),
        },
        "contextWindow": context_window,
        "maxTokens": max_tokens,
    });
    if let (Some(compat), Some(fields)) = (chat_compat(id), entry.as_object_mut()) {
        fields.insert("compat".to_owned(), compat);
    }
    entry
}

/// models.dev does not say how long a reply can be, and agents only use this as a ceiling.
pub(crate) const LISTED_MAX_OUTPUT_TOKENS: u64 = 16_384;

/// What DeepSeek's models need from an agent that speaks chat completions.
pub(crate) fn chat_compat(model: &str) -> Option<serde_json::Value> {
    model.to_ascii_lowercase().contains("deepseek").then(|| {
        serde_json::json!({
            "requiresReasoningContentForToolCalls": true,
            "reasoningContentField": "reasoning_content",
        })
    })
}

impl ChatRoute<'_> {
    /// What the model takes in, as OMP, Pi and OpenCode list it.
    pub fn input(&self) -> &'static [&'static str] {
        if self.images {
            &["text", "image"]
        } else {
            &["text"]
        }
    }

    /// As Pi's extension registers this routed model.
    pub fn registered_model(&self) -> serde_json::Value {
        registered_model_json(self.model, self.input(), self.about, self.cost)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub sign_up_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<KeySpec>,
    /// Base URL of its OpenAI-compatible API.
    pub openai: String,
    /// That API also serves OpenAI's Responses API, the only one Codex speaks.
    #[serde(default, skip_serializing)]
    pub responses: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic: Option<AnthropicApi>,
    /// Base URL of its Gemini API, which takes the key in `x-goog-api-key`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini: Option<String>,
    /// The provider's id on models.dev.
    #[serde(skip_serializing)]
    pub models_dev: Option<String>,
    /// The coding model the provider's own docs recommend, as its API names it.
    #[serde(skip_serializing)]
    pub model: Option<String>,
    /// The model an agent's own guide from the provider names, where it differs.
    #[serde(default, skip_serializing)]
    pub agent_models: BTreeMap<String, String>,
    /// The person added it, rather than Sikemux's catalogue holding it.
    #[serde(default, skip_deserializing)]
    pub custom: bool,
    /// An org's admin added its key for every member, rather than the person their own.
    #[serde(default, skip)]
    pub org: Option<ProviderOrg>,
}

/// Whether `route` names an org's key, whether or not this computer still holds it.
pub fn org_route(route: &str) -> bool {
    route.starts_with(ORG_ROUTE)
}

/// Whether `route` names a key of the org `org`.
pub fn route_of_org(route: &str, org: &str) -> bool {
    (route.strip_prefix(ORG_ROUTE))
        .and_then(|rest| rest.strip_prefix(org))
        .is_some_and(|rest| rest.starts_with('-'))
}

/// A catalogue provider's key an org's vault holds for its members.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgKey {
    pub org: ProviderOrg,
    /// The catalogue provider it is a key of.
    pub provider: String,
    pub key: String,
}

impl OrgKey {
    /// Its own route, apart from the person's own key to the same provider, so neither is ever
    /// taken for the other.
    pub fn route(&self) -> String {
        format!("{ORG_ROUTE}{}-{}", self.org.id, self.provider)
    }
}

/// A provider the person added, as Sikemux writes it down.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Custom {
    pub id: String,
    pub label: String,
    pub base_url: String,
    /// Wants a key, kept in the Keychain; a runner on this computer may not.
    pub keyed: bool,
    #[serde(default)]
    pub responses: bool,
    /// Base URL of its Anthropic-compatible API, when it serves one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic: Option<String>,
}

impl Custom {
    pub fn provider(self) -> Provider {
        let sign_up_url = url::Url::parse(&self.base_url)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_else(|_| self.base_url.clone());
        Provider {
            key: self.keyed.then(|| KeySpec {
                env: vec![CUSTOM_KEY_ENV.to_owned()],
                check: format!("{}/models", self.base_url),
            }),
            kind: if self.keyed { Kind::Api } else { Kind::Local },
            id: self.id,
            label: self.label,
            sign_up_url,
            openai: self.base_url,
            responses: self.responses,
            anthropic: self.anthropic.map(|url| AnthropicApi {
                url,
                auth: AnthropicAuth::Bearer,
            }),
            gemini: None,
            models_dev: None,
            model: None,
            agent_models: BTreeMap::new(),
            custom: true,
            org: None,
        }
    }

    pub fn of(provider: &Provider) -> Self {
        Self {
            id: provider.id.clone(),
            label: provider.label.clone(),
            base_url: provider.openai.clone(),
            keyed: provider.key.is_some(),
            responses: provider.responses,
            anthropic: provider.anthropic.as_ref().map(|api| api.url.clone()),
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "the catalogue is compiled in, and its tests parse it"
)]
static CATALOGUE: LazyLock<Vec<Arc<Provider>>> = LazyLock::new(|| {
    sikemux_base::json::from_str::<Vec<Provider>>(include_str!("../../model-providers.json"))
        .expect("model-providers.json is a valid catalogue")
        .into_iter()
        .map(Arc::new)
        .collect()
});

pub fn catalogue() -> &'static [Arc<Provider>] {
    &CATALOGUE
}

fn catalogued(id: &str) -> Option<&'static Arc<Provider>> {
    CATALOGUE.iter().find(|provider| provider.id == id)
}

pub fn key_names() -> BTreeSet<&'static str> {
    catalogue()
        .iter()
        .filter_map(|provider| provider.key.as_ref())
        .flat_map(|key| key.env.iter().map(String::as_str))
        .chain(["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", CUSTOM_KEY_ENV])
        .collect()
}

fn reads_connected(agent: &str) -> bool {
    agent_catalog::agent(agent)
        .is_some_and(|agent| matches!(agent.providers, Some(ProviderUse::Reads)))
}

fn is_keyed(id: &str) -> bool {
    catalogued(id).is_some_and(|provider| provider.key.is_some())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
}

/// What a launch adds to the agent's own: variables and arguments.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Wiring {
    pub env: BTreeMap<String, String>,
    pub args: Vec<String>,
}

fn check_helper(helper: &Helper, providers: &Providers) -> Result<(), String> {
    if helper.agent.is_empty() || helper.agent.len() > 64 {
        return Err("Pick the agent helpers run as".into());
    }
    if helper
        .model
        .as_ref()
        .is_some_and(|model| model.trim().is_empty() || model.len() > 200)
    {
        return Err("A helper's model is a name of at most 200 characters".into());
    }
    match helper
        .provider
        .as_deref()
        .map(|id| (id, providers.find(id)))
    {
        None => Ok(()),
        Some((id, None)) => Err(format!("Sikemux does not know a provider called {id}")),
        Some((_, Some(provider))) if !provider.routes(&helper.agent) => {
            Err(format!("{} cannot run on {}", helper.agent, provider.label))
        }
        Some(_) => Ok(()),
    }
}

impl Provider {
    /// This catalogue provider as `key` routes it: its own id, and labelled with the org.
    fn for_org(&self, key: &OrgKey) -> Self {
        Self {
            id: key.route(),
            label: format!("{} ({})", self.label, key.org.name),
            kind: self.kind,
            sign_up_url: self.sign_up_url.clone(),
            key: self.key.clone(),
            openai: self.openai.clone(),
            responses: self.responses,
            anthropic: self.anthropic.clone(),
            gemini: self.gemini.clone(),
            models_dev: self.models_dev.clone(),
            model: self.model.clone(),
            agent_models: self.agent_models.clone(),
            custom: false,
            org: Some(key.org.clone()),
        }
    }

    /// The model a chat of `agent` starts on here when none is picked: the
    /// recommended one while models.dev lists it and the provider serves it,
    /// else the newest that reasons and calls tools, else the first served.
    /// `served` is what the provider listed, when it was asked. Claude Code
    /// is told of a context of a million tokens by the `[1m]` suffix. None for an agent
    /// that [`picks_own_models`].
    pub fn coding_model(
        &self,
        agent: &str,
        feed: &Snapshot,
        served: Option<&[String]>,
    ) -> Option<String> {
        if picks_own_models(agent) {
            return None;
        }
        let serves = |id: &str| served.is_none_or(|served| served.iter().any(|model| model == id));
        let listed = self.models_dev.as_deref().and_then(|id| feed.models(id));
        let recommended = self
            .agent_models
            .get(agent)
            .or(self.model.as_ref())
            .filter(|model| {
                listed.is_some_and(|listed| listed.contains_key(*model)) && serves(model)
            });
        let newest = || {
            listed?
                .iter()
                .filter(|(id, model)| {
                    model.tool_call && model.reasoning && model.status.is_none() && serves(id)
                })
                .max_by(|(a_id, a), (b_id, b)| {
                    (&a.release_date, a_id).cmp(&(&b.release_date, b_id))
                })
                .map(|(id, _)| id)
        };
        let model = recommended.or_else(newest).or_else(|| served?.first())?;
        let long = agent == "claude"
            && listed
                .and_then(|listed| listed.get(model))
                .is_some_and(|facts| facts.limit.context >= 1_000_000);
        Some(if long {
            super::claude_model::long(model)
        } else {
            model.clone()
        })
    }

    /// It as an agent lists it beside its own, with the models models.dev says it can code
    /// with, newest first.
    fn listed<'a>(&self, feed: &'a Snapshot) -> Option<ListedProvider<'a>> {
        self.key.as_ref()?;
        let mut models: Vec<_> = feed
            .models(self.models_dev.as_deref()?)?
            .iter()
            .filter(|(_, model)| model.tool_call && model.status.is_none())
            .collect();
        models
            .sort_by(|(a_id, a), (b_id, b)| (&b.release_date, b_id).cmp(&(&a.release_date, a_id)));
        models.truncate(MAX_LISTED_MODELS);
        (!models.is_empty()).then(|| ListedProvider {
            id: self.agent_id(),
            label: self.label.clone(),
            base_url: self.reached_at("openai", &self.openai),
            models: models
                .into_iter()
                .map(|(id, model)| ListedModel {
                    id: id.clone(),
                    about: Some(model),
                    cost: model.cost,
                    discovered: None,
                })
                .collect(),
        })
    }

    /// A discovered local runner as an agent lists it beside its own, reached through the
    /// model proxy with the models it reported.
    fn listed_local<'a>(
        &self,
        feed: &'a Snapshot,
        served: &[String],
        facts: Option<&'a BTreeMap<String, DiscoveredModelFacts>>,
    ) -> Option<ListedProvider<'a>> {
        if self.kind != Kind::Local || served.is_empty() {
            return None;
        }
        let models = served
            .iter()
            .take(MAX_LISTED_MODELS)
            .map(|id| ListedModel {
                id: id.clone(),
                about: feed.serving(id),
                cost: None,
                discovered: facts.and_then(|facts| facts.get(id)),
            })
            .collect();
        Some(ListedProvider {
            id: self.agent_id(),
            label: self.label.clone(),
            base_url: self.reached_at("openai", &self.openai),
            models,
        })
    }

    /// Every provider serves OpenAI's chat completions.
    pub fn routes(&self, agent: &str) -> bool {
        match routed_api(agent) {
            Some(RoutedApi::Anthropic) => self.anthropic.is_some(),
            Some(RoutedApi::Responses) => self.speaks_responses(),
            Some(RoutedApi::Chat) => true,
            Some(RoutedApi::Gemini) => self.gemini.is_some(),
            None => false,
        }
    }

    fn speaks_responses(&self) -> bool {
        self.responses
    }

    /// The APIs it serves: `chat` completions, OpenAI's `responses`, `anthropic` messages and
    /// Google's `gemini`.
    pub fn speaks(&self) -> Vec<&'static str> {
        let mut apis = vec!["chat"];
        if self.speaks_responses() {
            apis.push("responses");
        }
        if self.anthropic.is_some() {
            apis.push("anthropic");
        }
        if self.gemini.is_some() {
            apis.push("gemini");
        }
        apis
    }

    /// The agent Sikemux runs it with: the one that speaks its best API.
    pub fn runs_with(&self) -> Option<&'static str> {
        routed_agents().find(|agent| self.routes(agent))
    }

    /// Its id as the agents that speak chat completions know it, apart from any
    /// provider of their own.
    fn agent_id(&self) -> String {
        agent_provider_id(&self.id)
    }

    /// `model` as the provider's API names it, when `agent` named it its own way.
    pub fn api_model<'a>(&self, agent: &str, model: &'a str) -> &'a str {
        match routed_api(agent) {
            Some(RoutedApi::Chat) => model
                .strip_prefix(&self.agent_id())
                .and_then(|rest| rest.strip_prefix('/'))
                .unwrap_or(model),
            _ => model,
        }
    }

    /// Whether `model` reads pictures, as models.dev says; one it does not know is taken to,
    /// as most models an agent codes with do, so pictures reach it rather than drop silently.
    fn reads_images(&self, feed: &Snapshot, agent: &str, model: &str) -> bool {
        self.listed_model(feed, agent, model)
            .and_then(|model| model.images)
            .unwrap_or(true)
    }

    /// `model` as models.dev lists it under this provider.
    fn listed_model<'f>(&self, feed: &'f Snapshot, agent: &str, model: &str) -> Option<&'f Model> {
        let model = self.api_model(agent, model);
        feed.models(self.models_dev.as_deref()?)?.get(model)
    }

    pub fn agent_model(&self, agent: &str, model: &str) -> String {
        let model = self.api_model(agent, model);
        match routed_api(agent) {
            Some(RoutedApi::Chat) => format!("{}/{model}", self.agent_id()),
            _ => model.to_owned(),
        }
    }

    /// Whether launches reach this provider through the core's model proxy: keyed providers
    /// so agents never hold keys, and local runners so every request crosses one proxy boundary.
    pub fn uses_proxy(&self) -> bool {
        self.key.is_some() || self.kind == Kind::Local
    }

    /// Where an agent reaches this provider's `api` at `url`: through the model proxy when
    /// it takes a key or runs locally, and directly otherwise.
    fn reached_at(&self, api: &str, url: &str) -> String {
        if self.uses_proxy() {
            format!("{MODEL_PROXY_SLOT}/{}/{api}", self.id)
        } else {
            url.to_owned()
        }
    }

    /// Points Antigravity's `agy` at this provider's Gemini API, with a token the model proxy
    /// swaps for the key.
    fn gemini_env(&self, env: &mut BTreeMap<String, String>) -> Option<()> {
        let url = self.gemini.as_ref()?;
        let token = if self.uses_proxy() {
            MODEL_TOKEN_SLOT.to_owned()
        } else {
            self.id.clone()
        };
        env.insert(
            "GOOGLE_GEMINI_BASE_URL".into(),
            self.reached_at("gemini", url),
        );
        env.insert("GEMINI_API_KEY".into(), token);
        Some(())
    }

    /// `agent` pointed at this provider and running `model`.
    /// Keyed providers and local runners both route through the model proxy with a minted token.
    /// OMP loads the extension at `omp_extension` to learn of the provider.
    /// Agents that speak chat completions are told what models.dev in `feed` says of the model.
    fn wiring(
        &self,
        agent: &str,
        model: Option<&str>,
        omp_extension: &Path,
        feed: &Snapshot,
        listed: Wiring,
    ) -> Option<Wiring> {
        if !self.routes(agent) {
            return None;
        }
        let Wiring { mut env, mut args } = listed;
        let token = if self.uses_proxy() {
            MODEL_TOKEN_SLOT.to_owned()
        } else {
            self.id.clone()
        };
        let openai = self.reached_at("openai", &self.openai);
        let api = routed_api(agent)?;
        if api == RoutedApi::Chat {
            let picked = model?;
            let listed_here = self.listed_model(feed, agent, picked);
            let model = self.api_model(agent, picked);
            let key_name = if self.uses_proxy() {
                MODEL_TOKEN_ENV
            } else {
                CUSTOM_KEY_ENV
            };
            env.insert(key_name.to_owned(), token);
            let route = ChatRoute {
                id: self.agent_id(),
                label: &self.label,
                base_url: &openai,
                key_name,
                model,
                agent_model: self.agent_model(agent, model),
                images: self.reads_images(feed, agent, picked),
                about: listed_here.or_else(|| feed.serving(model)),
                cost: listed_here.and_then(|model| model.cost),
                omp_extension,
            };
            agent_catalog::AgentKind::from_name(agent)?
                .ops()
                .route_chat(&route, &mut env, &mut args);
            return Some(Wiring { env, args });
        }
        if api == RoutedApi::Anthropic {
            let api = self.anthropic.as_ref()?;
            let (used, blanked) = match api.auth {
                AnthropicAuth::Bearer => ("ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"),
                AnthropicAuth::XApiKey => ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"),
            };
            env.insert(
                "ANTHROPIC_BASE_URL".into(),
                self.reached_at("anthropic", &api.url),
            );
            env.insert(used.into(), token);
            env.insert(blanked.into(), String::new());
            if let Some(model) = model {
                for tier in ["FABLE", "OPUS", "SONNET", "HAIKU"] {
                    env.insert(format!("ANTHROPIC_DEFAULT_{tier}_MODEL"), model.to_owned());
                }
            }
            return Some(Wiring { env, args });
        }
        if api == RoutedApi::Gemini {
            self.gemini_env(&mut env)?;
            return Some(Wiring { env, args });
        }
        let mut config = |key: &str, value: &str| {
            args.push("-c".to_owned());
            args.push(format!("{key}={}", serde_json::Value::from(value)));
        };
        let key_env = match &self.key {
            Some(spec) => spec.env.first()?.as_str(),
            None => MODEL_TOKEN_ENV,
        };
        let table = format!("model_providers.{}", self.id);
        config(&format!("{table}.name"), &self.label);
        config(&format!("{table}.base_url"), &openai);
        config(&format!("{table}.env_key"), key_env);
        env.insert(key_env.to_owned(), token);
        config("model_provider", &self.id);
        if let Some(model) = model {
            config("model", model);
        }
        Some(Wiring { env, args })
    }
}

/// Which providers have a key saved, kept in a file the app and the core both
/// read, the providers the person added, and the keys this process has read,
/// so a launch does not start the Keychain tool for every provider every time.
pub struct Providers {
    path: PathBuf,
    custom_path: PathBuf,
    helper_path: PathBuf,
    omp_extension: PathBuf,
    state: Arc<Mutex<State>>,
    feed: Feed,
}

#[derive(Default)]
struct State {
    /// When the list was last written, so a change another process made is noticed.
    stamp: Option<SystemTime>,
    connected: BTreeSet<String>,
    custom_stamp: Option<SystemTime>,
    custom: Vec<Arc<Provider>>,
    keys: HashMap<String, String>,
    /// The org keys this host's org vaults hold, by route. Never written to disk.
    org: BTreeMap<String, (Arc<Provider>, String)>,
    /// Local runners discovered by `LocalModelWatcher` (drop-in manifests + auto-probed servers).
    discovered_local: Vec<Arc<Provider>>,
    /// Transient auth tokens resolved from drop-in manifest `auth.envVar` / `auth.tokenFile`.
    discovered_local_keys: HashMap<String, String>,
    /// Per-model metadata advertised by drop-in manifests.
    discovered_local_model_facts: BTreeMap<String, BTreeMap<String, DiscoveredModelFacts>>,
    /// Models last discovered on reachable `Kind::Local` runners, refreshed off hot paths.
    local_models: BTreeMap<String, Vec<String>>,
    local_probed_at: Option<Instant>,
    local_probing: bool,
}

/// Holds the in-flight discovery slot for [`Providers`] and releases it on drop.
pub struct LocalProbeGuard {
    state: Arc<Mutex<State>>,
    finished: bool,
}

impl LocalProbeGuard {
    pub fn finish(mut self, discovered: BTreeMap<String, Vec<String>>) {
        let mut state = self.state.locked();
        state.local_models = discovered;
        state.local_probed_at = Some(Instant::now());
        state.local_probing = false;
        self.finished = true;
    }
}

impl Drop for LocalProbeGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.state.locked().local_probing = false;
        }
    }
}

impl State {
    fn holds_key(&self, id: &str) -> bool {
        self.connected.contains(id)
            || self.org.contains_key(id)
            || self.discovered_local_keys.contains_key(id)
            || self
                .custom
                .iter()
                .any(|provider| provider.id == id && provider.key.is_some())
    }

    fn all_deduped(&self) -> Vec<Arc<Provider>> {
        let custom_ids: BTreeSet<&str> = self
            .custom
            .iter()
            .map(|provider| provider.id.as_str())
            .collect();
        let mut out = Vec::with_capacity(
            catalogue().len() + self.discovered_local.len() + self.custom.len() + self.org.len(),
        );
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for provider in catalogue() {
            let chosen = if provider.kind == Kind::Local {
                self.discovered_local
                    .iter()
                    .find(|discovered| discovered.id == provider.id)
                    .unwrap_or(provider)
            } else {
                provider
            };
            if seen.insert(chosen.id.clone()) {
                out.push(chosen.clone());
            }
        }
        for provider in &self.discovered_local {
            if !custom_ids.contains(provider.id.as_str()) && seen.insert(provider.id.clone()) {
                out.push(provider.clone());
            }
        }
        for provider in &self.custom {
            if seen.insert(provider.id.clone()) {
                out.push(provider.clone());
            }
        }
        for (provider, _) in self.org.values() {
            if seen.insert(provider.id.clone()) {
                out.push(provider.clone());
            }
        }
        out
    }
}

impl Providers {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("model-providers.json"),
            custom_path: data_dir.join("custom-model-providers.json"),
            helper_path: data_dir.join("model-helper.json"),
            omp_extension: data_dir.join("omp-model-provider.js"),
            state: Arc::default(),
            feed: Feed::new(data_dir),
        }
    }

    pub fn find(&self, id: &str) -> Option<Arc<Provider>> {
        if let Some(provider) = catalogued(id) {
            if provider.kind != Kind::Local {
                return Some(provider.clone());
            }
        }
        let state = self.fresh();
        if let Some(provider) = state
            .discovered_local
            .iter()
            .find(|provider| provider.id == id)
        {
            return Some(provider.clone());
        }
        if let Some(provider) = catalogued(id) {
            return Some(provider.clone());
        }
        state
            .custom
            .iter()
            .find(|provider| provider.id == id)
            .or_else(|| state.org.get(id).map(|(provider, _)| provider))
            .cloned()
    }

    /// Replaces the org keys this host holds. A key of a provider the catalogue lacks is left out.
    pub fn set_org_keys(&self, keys: &[OrgKey]) {
        let org = keys
            .iter()
            .filter_map(|key| {
                let provider = catalogued(&key.provider)?.for_org(key);
                Some((key.route(), (Arc::new(provider), key.key.clone())))
            })
            .collect();
        self.state.locked().org = org;
    }

    /// The provider OMP or OpenCode names `name`, when it is one Sikemux handed them.
    pub fn named_by_agent(&self, name: &str) -> Option<Arc<Provider>> {
        self.find(name.strip_prefix(AGENT_ID_PREFIX)?)
    }

    /// The provider a model OMP or OpenCode names `sikemux-<id>/<model>` runs on.
    pub fn routing(&self, model: &str) -> Option<Arc<Provider>> {
        self.find(routed_id(model)?)
    }

    /// The catalogue's providers, discovered local runners, those the person added, then the orgs' keys.
    pub fn all(&self) -> Vec<Arc<Provider>> {
        self.fresh().all_deduped()
    }

    /// Replaces the discovered local runners, their transient auth keys, models, and model facts.
    pub fn apply_local_discovery(&self, update: LocalDiscoveryUpdate) {
        let mut state = self.fresh();
        let custom_ids: BTreeSet<String> = state
            .custom
            .iter()
            .map(|provider| provider.id.clone())
            .collect();
        let mut providers = Vec::with_capacity(update.providers.len());
        let mut seen = BTreeSet::new();
        for provider in update.providers {
            let collides_cloud = catalogued(&provider.id).is_some_and(|p| p.kind != Kind::Local);
            if collides_cloud || custom_ids.contains(&provider.id) || provider.kind != Kind::Local {
                continue;
            }
            if seen.insert(provider.id.clone()) {
                providers.push(provider);
            }
        }
        state.discovered_local = providers;
        state.discovered_local_keys = update
            .keys
            .into_iter()
            .filter(|(id, _)| seen.contains(id))
            .collect();
        state.discovered_local_model_facts = update
            .model_facts
            .into_iter()
            .filter(|(id, _)| seen.contains(id))
            .collect();
        state.local_models = update.models;
        state.local_probed_at = Some(Instant::now());
        state.local_probing = false;
    }

    /// User-added custom providers that run locally (`Kind::Local`).
    pub fn custom_local_providers(&self) -> Vec<Arc<Provider>> {
        self.fresh()
            .custom
            .iter()
            .filter(|provider| provider.kind == Kind::Local)
            .cloned()
            .collect()
    }

    /// Model metadata advertised for `provider_id` by drop-in manifests, if any.
    pub fn discovered_model_facts(
        &self,
        provider_id: &str,
    ) -> BTreeMap<String, DiscoveredModelFacts> {
        self.fresh()
            .discovered_local_model_facts
            .get(provider_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Whether the cached local discovery snapshot is missing or older than `LOCAL_PROBE_TTL`.
    pub fn is_local_probe_stale(&self) -> bool {
        let state = self.state.locked();
        state
            .local_probed_at
            .is_none_or(|at| at.elapsed() >= LOCAL_PROBE_TTL)
    }

    /// Keeps `custom` and its `key`, replacing a provider of the same id.
    pub fn add_custom(&self, custom: Custom, key: Option<String>) -> Result<Arc<Provider>, String> {
        if catalogued(&custom.id).is_some() {
            return Err(format!("{} is already in Sikemux's list", custom.label));
        }
        if let Some(key) = &key {
            sikemux_keychain::write(KEY_SERVICE, &custom.id, key)
                .map_err(|error| error.to_string())?;
        }
        let provider = Arc::new(custom.provider());
        let mut state = self.fresh();
        state.custom.retain(|kept| kept.id != provider.id);
        state.custom.push(provider.clone());
        self.write_custom(&mut state)?;
        match key.and_then(own_value) {
            Some(key) => state.keys.insert(provider.id.clone(), key),
            None => state.keys.remove(&provider.id),
        };
        Ok(provider)
    }

    pub fn remove_custom(&self, id: &str) -> Result<(), String> {
        let mut state = self.fresh();
        let Some(at) = state.custom.iter().position(|provider| provider.id == id) else {
            return Err(format!(
                "Sikemux holds no provider called {id} that you added"
            ));
        };
        if state
            .custom
            .get(at)
            .is_some_and(|provider| provider.key.is_some())
        {
            sikemux_keychain::delete(KEY_SERVICE, id).map_err(|error| error.to_string())?;
        }
        state.custom.remove(at);
        state.keys.remove(id);
        state.local_models.remove(id);
        self.write_custom(&mut state)
    }

    fn write_custom(&self, state: &mut State) -> Result<(), String> {
        let records: Vec<_> = state
            .custom
            .iter()
            .map(|provider| Custom::of(provider))
            .collect();
        let bytes = serde_json::to_vec(&records).map_err(|error| error.to_string())?;
        sikemux_process::files::write_atomic(&self.custom_path, &bytes, false)
            .map_err(|error| error.to_string())?;
        state.custom_stamp = modified(&self.custom_path);
        Ok(())
    }

    /// What models.dev says of every provider's models. Reads the disk, so it blocks.
    pub fn feed(&self) -> Arc<Snapshot> {
        self.feed.current()
    }

    /// The model a chat of `agent` starts on at the provider `id` when none
    /// is picked. Reads the disk, so it blocks.
    pub fn coding_model(&self, id: &str, agent: &str) -> Option<String> {
        let served = self.local_models(id);
        self.find(id)?
            .coding_model(agent, &self.feed(), served.as_deref())
    }

    /// Claims a background local-runner probe when the cached snapshot is missing or stale.
    pub fn begin_local_probe(&self) -> Option<(LocalProbeGuard, Vec<Arc<Provider>>)> {
        let mut state = self.fresh();
        if state.local_probing
            || state
                .local_probed_at
                .is_some_and(|at| at.elapsed() < LOCAL_PROBE_TTL)
        {
            return None;
        }
        state.local_probing = true;
        let locals: Vec<Arc<Provider>> = catalogue()
            .iter()
            .chain(state.custom.iter())
            .filter(|provider| provider.kind == Kind::Local)
            .cloned()
            .collect();
        drop(state);
        Some((
            LocalProbeGuard {
                state: Arc::clone(&self.state),
                finished: false,
            },
            locals,
        ))
    }

    /// Replaces the cached discovered models for local runners after a full sweep.
    pub fn finish_local_probe(&self, discovered: BTreeMap<String, Vec<String>>) {
        let mut state = self.state.locked();
        state.local_models = discovered;
        state.local_probed_at = Some(Instant::now());
        state.local_probing = false;
    }

    /// Updates one local runner's cached models after it is added, probed, or removed.
    pub fn set_local_models(&self, id: &str, models: Option<Vec<String>>) {
        let mut state = self.state.locked();
        match models {
            Some(models) => {
                state.local_models.insert(id.to_owned(), models);
            }
            None => {
                state.local_models.remove(id);
            }
        }
    }

    /// Cached models last seen on local runner `id`, without probing.
    pub fn local_models(&self, id: &str) -> Option<Vec<String>> {
        self.fresh().local_models.get(id).cloned()
    }

    /// Cached models last seen on all discovered local runners, without probing.
    pub fn all_local_models(&self) -> BTreeMap<String, Vec<String>> {
        self.fresh().local_models.clone()
    }

    fn fresh(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.locked();
        let custom_stamp = modified(&self.custom_path);
        if custom_stamp != state.custom_stamp {
            state.custom = sikemux_process::files::read_or_set_aside(&self.custom_path, |bytes| {
                sikemux_base::json::from_slice::<Vec<Custom>>(bytes)
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|custom| catalogued(&custom.id).is_none())
            .map(|custom| Arc::new(custom.provider()))
            .collect();
            state.keys.clear();
            let custom_ids: BTreeSet<String> = state
                .custom
                .iter()
                .map(|provider| provider.id.clone())
                .collect();
            let discovered_ids: BTreeSet<String> = state
                .discovered_local
                .iter()
                .map(|provider| provider.id.clone())
                .collect();
            state.local_models.retain(|id, _| {
                catalogued(id).is_some() || custom_ids.contains(id) || discovered_ids.contains(id)
            });
            state.custom_stamp = custom_stamp;
        }
        let stamp = modified(&self.path);
        if stamp != state.stamp {
            state.connected = sikemux_process::files::read_or_set_aside(&self.path, |bytes| {
                sikemux_base::json::from_slice::<BTreeSet<String>>(bytes)
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|id| is_keyed(id))
            .collect();
            state.keys.clear();
            state.stamp = stamp;
        }
        state
    }

    pub fn connected(&self) -> BTreeSet<String> {
        self.fresh().connected.clone()
    }

    /// Written even when unchanged, so a process holding a replaced key reads it again.
    pub fn set_connected(&self, id: &str, connected: bool) -> Result<(), String> {
        let mut state = self.fresh();
        if connected {
            state.connected.insert(id.to_owned());
        } else {
            state.connected.remove(id);
        }
        let bytes = serde_json::to_vec(&state.connected).map_err(|error| error.to_string())?;
        sikemux_process::files::write_atomic(&self.path, &bytes, false)
            .map_err(|error| error.to_string())?;
        state.stamp = modified(&self.path);
        Ok(())
    }

    /// Read afresh each time: it is small, and asked for only as agents start.
    pub fn helper(&self) -> Option<Helper> {
        let bytes = std::fs::read(&self.helper_path).ok()?;
        sikemux_base::json::from_slice::<Helper>(&bytes)
            .ok()
            .filter(|helper| check_helper(helper, self).is_ok())
    }

    pub fn set_helper(&self, helper: Option<&Helper>) -> Result<(), String> {
        let Some(helper) = helper else {
            return match std::fs::remove_file(&self.helper_path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(error.to_string())
                }
                _ => Ok(()),
            };
        };
        check_helper(helper, self)?;
        let bytes = serde_json::to_vec(helper).map_err(|error| error.to_string())?;
        sikemux_process::files::write_atomic(&self.helper_path, &bytes, false)
            .map_err(|error| error.to_string())
    }

    /// Connects the catalogue's provider `id` with `key`, in the Keychain.
    pub fn save_key(&self, id: &str, key: String) -> Result<(), String> {
        sikemux_keychain::write(KEY_SERVICE, id, &key).map_err(|error| error.to_string())?;
        self.remember_key(id, own_value(key));
        self.set_connected(id, true)
    }

    pub fn remember_key(&self, id: &str, key: Option<String>) {
        let mut state = self.fresh();
        match key {
            Some(key) => state.keys.insert(id.to_owned(), key),
            None => state.keys.remove(id),
        };
    }

    /// The key of a connected provider. Reads the Keychain, so it blocks.
    pub fn key(&self, id: &str) -> Option<String> {
        {
            let state = self.fresh();
            if !state.holds_key(id) {
                return None;
            }
            if let Some((_, key)) = state.org.get(id) {
                return Some(key.clone());
            }
            if let Some(key) = state.discovered_local_keys.get(id) {
                return Some(key.clone());
            }
            if let Some(key) = state.keys.get(id) {
                return Some(key.clone());
            }
        }
        let key = match sikemux_keychain::read(KEY_SERVICE, id) {
            Ok(key) => key?,
            Err(error) => {
                eprintln!("Sikemux could not read the {id} key: {error}");
                return None;
            }
        };
        let key = match sikemux_keychain::reference::resolve(&key) {
            Ok(key) => key,
            Err(error) => {
                eprintln!("Sikemux could not read the {id} key: {error}");
                return None;
            }
        };
        self.remember_key(id, Some(key.clone()));
        Some(key)
    }

    /// The keys connected for `agent`, under the names it looks for, for telling whether
    /// it can sign in. Never handed to the agent. Reads the Keychain, so it blocks.
    pub fn environment(&self, agent: &str) -> BTreeMap<String, String> {
        if !reads_connected(agent) {
            return BTreeMap::new();
        }
        self.connected()
            .iter()
            .filter_map(|id| Some((&catalogued(id)?.key.as_ref()?.env, self.key(id)?)))
            .flat_map(|(names, key)| names.iter().map(move |name| (name.clone(), key.clone())))
            .collect()
    }

    /// The connected provider an agent on the Gemini API runs on when it is not signed in.
    pub fn gemini_route(&self, agent: &str) -> Option<&'static Provider> {
        if routed_api(agent) != Some(RoutedApi::Gemini) {
            return None;
        }
        let connected = self.connected();
        catalogue()
            .iter()
            .find(|provider| provider.routes(agent) && connected.contains(&provider.id))
            .map(Arc::as_ref)
    }

    /// Tells an agent that reads connected providers of each one, through the model proxy,
    /// adding to `env` and `args`. Reads the disk, so it blocks.
    pub fn list_connected(
        &self,
        agent: &str,
        env: &mut BTreeMap<String, String>,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        if routed_api(agent) == Some(RoutedApi::Gemini) {
            if let Some(provider) = self.gemini_route(agent) {
                provider.gemini_env(env);
            }
            return Ok(());
        }
        if !reads_connected(agent) {
            return Ok(());
        }
        let Some(kind) = agent_catalog::AgentKind::from_name(agent) else {
            return Ok(());
        };
        let feed = self.feed();
        let (connected, all_providers, local_models, model_facts) = {
            let state = self.fresh();
            (
                state.connected.clone(),
                state.all_deduped(),
                state.local_models.clone(),
                state.discovered_local_model_facts.clone(),
            )
        };
        let mut listed: Vec<_> = connected
            .iter()
            .filter_map(|id| catalogued(id)?.listed(&feed))
            .collect();
        for provider in &all_providers {
            let agent_id = provider.agent_id();
            if provider.kind == Kind::Local && !listed.iter().any(|item| item.id == agent_id) {
                if let Some(served) = local_models.get(&provider.id) {
                    let facts = model_facts.get(&provider.id);
                    if let Some(local) = provider.listed_local(&feed, served, facts) {
                        listed.push(local);
                    }
                }
            }
        }
        if listed.is_empty() {
            return Ok(());
        }
        kind.ops()
            .prepare_route(&self.omp_extension)
            .map_err(|error| {
                format!("Sikemux could not prepare {}: {error}", kind.entry().label)
            })?;
        kind.ops()
            .list_connected(&listed, &self.omp_extension, env, args);
        env.insert(MODEL_TOKEN_ENV.to_owned(), MODEL_TOKEN_SLOT.to_owned());
        Ok(())
    }

    /// What `agent` starts with: the connected providers it reads or, when `provider` is
    /// named, also what points it there in place of its maker's account. Fails
    /// rather than let that account pay for a turn meant for the provider.
    /// `model` is the one picked, or the provider's [`Providers::coding_model`].
    /// Reads the Keychain, so it blocks.
    pub fn wiring(
        &self,
        agent: &str,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<Wiring, String> {
        let subagent = self
            .helper()
            .as_ref()
            .and_then(|helper| helper.subagent_model(agent, provider))
            .map(|model| ("CLAUDE_CODE_SUBAGENT_MODEL".to_owned(), model.to_owned()));
        let mut listed = Wiring::default();
        self.list_connected(agent, &mut listed.env, &mut listed.args)?;
        let Some(id) = provider else {
            listed.env.extend(subagent);
            return Ok(listed);
        };
        let provider = self
            .find(id)
            .ok_or_else(|| format!("Sikemux does not know a provider called {id}"))?;
        if provider.key.is_some() && self.key(id).is_none() {
            return Err(format!(
                "Connect {} in Settings to run chats on it",
                provider.label
            ));
        }
        if !provider.routes(agent) {
            return Err(format!("{agent} cannot run on {}", provider.label));
        }
        if let Some(kind) = agent_catalog::AgentKind::from_name(agent) {
            kind.ops()
                .prepare_route(&self.omp_extension)
                .map_err(|error| {
                    format!(
                        "Sikemux could not prepare {} for {}: {error}",
                        kind.entry().label,
                        provider.label
                    )
                })?;
        }
        let mut wiring = provider
            .wiring(agent, model, &self.omp_extension, &self.feed(), listed)
            .ok_or_else(|| format!("Pick a model of {} for {agent} to run", provider.label))?;
        wiring.env.extend(subagent);
        Ok(wiring)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_connected_list_survives_a_restart_and_drops_unknown_providers() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("model-providers.json");
        std::fs::write(&path, r#"["baseten","retired-provider"]"#).expect("write list");
        let store = Providers::new(directory.path());
        assert_eq!(store.connected(), BTreeSet::from(["baseten".to_string()]));
        store.set_connected("groq", true).expect("connect");
        assert_eq!(
            Providers::new(directory.path()).connected(),
            BTreeSet::from(["baseten".to_string(), "groq".to_string()])
        );
        store.set_connected("baseten", false).expect("disconnect");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read list"),
            r#"["groq"]"#
        );
    }

    #[test]
    fn every_provider_has_its_own_id() {
        let ids: BTreeSet<_> = catalogue().iter().map(|provider| &provider.id).collect();
        assert_eq!(ids.len(), catalogue().len());
        for provider in catalogue() {
            assert_eq!(
                provider.key.is_none(),
                provider.kind == Kind::Local,
                "{}",
                provider.id
            );
            assert!(
                provider.sign_up_url.starts_with("https://"),
                "{}",
                provider.id
            );
            if let Some(spec) = &provider.key {
                assert!(spec.check.starts_with("https://"), "{}", provider.id);
                assert!(!spec.env.is_empty(), "{}", provider.id);
            }
        }
    }

    #[test]
    fn unrouted_model_strips_only_sikemux_routing_prefixes() {
        assert_eq!(
            routed_id("sikemux-local-3425/workbuddy/hy4flash-free"),
            Some("local-3425")
        );
        assert_eq!(
            unrouted_model("sikemux-local-3425/workbuddy/hy4flash-free"),
            "workbuddy/hy4flash-free"
        );
        assert_eq!(
            unrouted_model("sikemux-groq/llama-3.3-70b"),
            "llama-3.3-70b"
        );
        assert_eq!(
            unrouted_model("anthropic/claude-sonnet-4"),
            "anthropic/claude-sonnet-4"
        );
        assert_eq!(unrouted_model("gpt-5.4"), "gpt-5.4");
        assert_eq!(routed_id("sikemux-/foo"), None);
        assert_eq!(unrouted_model("sikemux-/foo"), "sikemux-/foo");
        assert_eq!(routed_id("sikemux-groq/"), None);
        assert_eq!(unrouted_model("sikemux-groq/"), "sikemux-groq/");
    }

    #[test]
    fn local_providers_route_through_model_proxy_and_fix_codex_keyless_base_url() {
        let ollama = catalogued("ollama").expect("ollama in catalogue");
        assert!(ollama.uses_proxy());
        assert_eq!(
            ollama.reached_at("openai", &ollama.openai),
            format!("{MODEL_PROXY_SLOT}/ollama/openai")
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let ext = dir.path().join("omp.ts");
        let feed = Snapshot::default();
        let codex = ollama
            .wiring(
                "codex",
                Some("qwen3-coder:30b"),
                &ext,
                &feed,
                Wiring::default(),
            )
            .expect("codex wiring for ollama");
        assert_eq!(
            codex.env.get(MODEL_TOKEN_ENV).map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
        let expected_base =
            format!("model_providers.ollama.base_url=\"{MODEL_PROXY_SLOT}/ollama/openai\"");
        assert!(
            codex.args.contains(&expected_base),
            "codex args missing base_url: {:?}",
            codex.args
        );
        assert!(codex.args.contains(&format!(
            "model_providers.ollama.env_key=\"{MODEL_TOKEN_ENV}\""
        )));
        assert!(codex.args.contains(&"model_provider=\"ollama\"".to_owned()));
        assert!(codex.args.contains(&"model=\"qwen3-coder:30b\"".to_owned()));

        let custom_local = Custom {
            id: "local-18080".to_owned(),
            label: "Local 18080".to_owned(),
            base_url: "http://127.0.0.1:18080/v1".to_owned(),
            keyed: false,
            responses: true,
            anthropic: None,
        }
        .provider();
        assert_eq!(custom_local.kind, Kind::Local);
        assert!(custom_local.uses_proxy());
        let custom_codex = custom_local
            .wiring("codex", Some("qwen3"), &ext, &feed, Wiring::default())
            .expect("codex wiring for custom keyless local");
        assert!(custom_codex.args.contains(&format!(
            "model_providers.local-18080.base_url=\"{MODEL_PROXY_SLOT}/local-18080/openai\""
        )));
        assert_eq!(
            custom_codex.env.get(MODEL_TOKEN_ENV).map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
    }

    #[test]
    fn pi_routes_local_models_at_rank_4() {
        let agents: Vec<_> = routed_agents().collect();
        let omp_pos = agents
            .iter()
            .position(|agent| *agent == "omp")
            .expect("omp");
        let pi_pos = agents.iter().position(|agent| *agent == "pi").expect("pi");
        let opencode_pos = agents
            .iter()
            .position(|agent| *agent == "opencode")
            .expect("opencode");
        assert!(omp_pos < pi_pos && pi_pos < opencode_pos, "{agents:?}");

        let ollama = catalogued("ollama").expect("ollama in catalogue");
        assert!(ollama.routes("pi"));

        let dir = tempfile::tempdir().expect("tempdir");
        let ext = dir.path().join("omp.ts");
        let feed = Snapshot::default();
        let wired = ollama
            .wiring("pi", Some("qwen3:14b"), &ext, &feed, Wiring::default())
            .expect("pi wiring for ollama");
        assert_eq!(
            wired.env.get(MODEL_TOKEN_ENV).map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
        assert!(wired
            .args
            .windows(2)
            .any(|pair| pair == ["--model", "sikemux-ollama/qwen3:14b"]));
        let registered: serde_json::Value = serde_json::from_str(
            wired
                .env
                .get(MODEL_PROVIDERS_ENV)
                .expect("SIKEMUX_MODEL_PROVIDERS"),
        )
        .expect("json");
        let list = registered.as_array().expect("provider array");
        let entry = list
            .iter()
            .find(|item| item["id"] == "sikemux-ollama")
            .expect("sikemux-ollama entry");
        assert_eq!(
            entry["baseUrl"],
            format!("{MODEL_PROXY_SLOT}/ollama/openai")
        );
        assert_eq!(entry["apiKey"], MODEL_TOKEN_ENV);
        assert_eq!(entry["models"][0]["id"], "qwen3:14b");
    }

    #[test]
    fn opencode_route_chat_pins_main_and_auxiliary_agents_to_routed_model() {
        let omlx = Custom {
            id: "omlx".to_owned(),
            label: "oMLX".to_owned(),
            base_url: "http://127.0.0.1:8000/v1".to_owned(),
            keyed: false,
            responses: true,
            anthropic: Some("http://127.0.0.1:8000".to_owned()),
        }
        .provider();
        let dir = tempfile::tempdir().expect("tempdir");
        let ext = dir.path().join("omp.ts");
        let feed = Snapshot::default();
        let wired = omlx
            .wiring(
                "opencode",
                Some("qwen4-abliterated"),
                &ext,
                &feed,
                Wiring::default(),
            )
            .expect("opencode wiring for omlx");
        assert_eq!(
            wired.env.get(MODEL_TOKEN_ENV).map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
        let config: serde_json::Value = serde_json::from_str(
            wired
                .env
                .get("OPENCODE_CONFIG_CONTENT")
                .expect("OPENCODE_CONFIG_CONTENT"),
        )
        .expect("json");
        assert_eq!(config["model"], "sikemux-omlx/qwen4-abliterated");
        for agent in ["title", "compaction", "summary"] {
            assert_eq!(
                config["agents"][agent]["model"], "sikemux-omlx/qwen4-abliterated",
                "auxiliary agent {agent} must stay pinned to routed model"
            );
        }
    }

    #[test]
    fn list_connected_and_coding_model_expose_cached_local_runners_without_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Providers::new(dir.path());
        store.set_local_models("ollama", Some(vec!["qwen3-coder:30b".to_owned()]));
        assert_eq!(
            store.coding_model("ollama", "pi"),
            Some("qwen3-coder:30b".to_owned())
        );

        let mut env = BTreeMap::new();
        let mut args = Vec::new();
        store
            .list_connected("pi", &mut env, &mut args)
            .expect("list_connected");
        assert_eq!(
            env.get(MODEL_TOKEN_ENV).map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
        let registered: serde_json::Value =
            serde_json::from_str(env.get(MODEL_PROVIDERS_ENV).expect("providers json"))
                .expect("json");
        let list = registered.as_array().expect("array");
        let ollama = list
            .iter()
            .find(|item| item["id"] == "sikemux-ollama")
            .expect("ollama listed");
        assert_eq!(
            ollama["baseUrl"],
            format!("{MODEL_PROXY_SLOT}/ollama/openai")
        );
        assert_eq!(ollama["models"][0]["id"], "qwen3-coder:30b");
    }
}
