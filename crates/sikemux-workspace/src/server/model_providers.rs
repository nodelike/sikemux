//! Where agents get models besides their makers' own accounts: pay-per-token
//! APIs, coding plans and runners on this host. The catalogue in
//! `model-providers.json` holds every provider's facts. Connecting a keyed
//! provider saves its key in the host's Keychain, hands it to OpenCode, Pi and
//! OMP as they start, and lets Claude Code and Codex chats run on it.

use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::model_providers::ModelProvider;
pub use sikemux_calls::model_providers::{
    CheckParams, Choices, ConnectParams, HelperParams, ModelFacts, ModelRoute, ProviderParams,
    RoutesParams,
};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::{Client, StatusCode};
use serde::Deserialize;
use sikemux_process::sync::Locked;

use crate::launch::model_feed::Snapshot;
use crate::launch::providers::{
    self, DiscoveredModelFacts, Helper, Kind, Provider, Providers, KEY_SERVICE,
};
use sikemux_wire::protocol::ChatLaunch;

use super::connection::blocking;
use super::{Core, CoreError, CoreResult};

pub mod adding;
pub mod checks;

pub use adding::{add, read, remove};

use crate::launch::claude_model::api_name as api_model;
pub use checks::Check;

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const RUNNER_TIMEOUT: Duration = Duration::from_secs(2);
const SERVED_MODELS_TTL: Duration = Duration::from_secs(300);

type ServedCache = HashMap<String, (Instant, Vec<String>, Choices)>;

fn served_cache() -> &'static Mutex<ServedCache> {
    static CACHE: OnceLock<Mutex<ServedCache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

pub(super) fn forget_served_models(id: &str) {
    served_cache().locked().remove(id);
}

fn keyed(core: &Core, id: &str) -> CoreResult<Arc<Provider>> {
    let provider = known(core, id)?;
    if provider.key.is_none() {
        return Err(format!("{} runs on this host and needs no key", provider.label).into());
    }
    Ok(provider)
}

/// A provider whose key the person keeps themselves, not one an org's admins added.
fn own_keyed(core: &Core, id: &str) -> CoreResult<Arc<Provider>> {
    let provider = keyed(core, id)?;
    if let Some(org) = &provider.org {
        return Err(format!("{}'s admins change the key of {}", org.name, provider.label).into());
    }
    Ok(provider)
}

fn known(core: &Core, id: &str) -> CoreResult<Arc<Provider>> {
    store(core)?
        .find(id)
        .ok_or_else(|| CoreError::from(format!("Sikemux does not know a provider called {id}")))
}

fn choices(
    provider: &Provider,
    feed: &Snapshot,
    served: Option<&[String]>,
    discovered_facts: Option<&BTreeMap<String, DiscoveredModelFacts>>,
) -> Choices {
    let model = provider.coding_model("", feed, served);
    let defaults: BTreeMap<_, _> = providers::routed_agents()
        .filter(|agent| provider.routes(agent))
        .filter_map(|agent| {
            let model = provider.coding_model(agent, feed, served)?;
            Some((agent.to_owned(), model))
        })
        .collect();
    let listed = provider
        .models_dev
        .as_deref()
        .and_then(|id| feed.models(id));
    let named = served
        .map(|served| served.iter().map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_else(|| {
            model
                .iter()
                .chain(defaults.values())
                .map(|model| api_model(model))
                .collect()
        });
    let facts = named
        .into_iter()
        .filter_map(|name| {
            let from_feed = listed.and_then(|map| map.get(name));
            let from_manifest = discovered_facts.and_then(|map| map.get(name));
            if from_feed.is_none() && from_manifest.is_none() {
                return None;
            }
            let cost = from_feed.and_then(|m| m.cost).unwrap_or_default();
            let facts = ModelFacts {
                context: from_manifest
                    .and_then(|m| m.context_window)
                    .or_else(|| from_feed.map(|m| m.limit.context))
                    .unwrap_or(0),
                input: cost.input,
                output: cost.output,
                tool_call: from_manifest
                    .and_then(|m| m.tools)
                    .or_else(|| from_feed.map(|m| m.tool_call))
                    .unwrap_or(false),
            };
            Some((name.to_owned(), facts))
        })
        .collect();
    Choices {
        model,
        defaults,
        facts,
    }
}

fn entry(
    core: &Core,
    provider: Arc<Provider>,
    connected: bool,
    feed: &Snapshot,
    models: Option<Vec<String>>,
    discovered_facts: Option<&BTreeMap<String, DiscoveredModelFacts>>,
) -> ModelProvider {
    let local_meta = core.workspaces().local_models.meta_for(&provider.id);
    ModelProvider {
        connected,
        choices: choices(&provider, feed, models.as_deref(), discovered_facts),
        models,
        agents: providers::routed_agents()
            .filter(|agent| provider.routes(agent))
            .map(str::to_owned)
            .collect(),
        runs_with: provider.runs_with().map(str::to_owned),
        speaks: provider.speaks().into_iter().map(str::to_owned).collect(),
        checks: core.workspaces().model_checks.of(&provider),
        id: provider.id.clone(),
        label: provider.label.clone(),
        kind: provider.kind,
        sign_up_url: provider.sign_up_url.clone(),
        key: provider.key.clone(),
        openai: provider.openai.clone(),
        anthropic: provider.anthropic.clone(),
        custom: provider.custom,
        org: provider.org.clone(),
        local_meta,
    }
}

fn store(core: &Core) -> CoreResult<&Providers> {
    core.workspaces()
        .providers()
        .ok_or_else(|| CoreError::from("Sikemux keeps no provider keys here"))
}

/// `work` on the host's providers, off the async threads: they read the disk and the Keychain.
async fn on_store<T: Send + 'static>(
    core: &Arc<Core>,
    work: impl FnOnce(&Providers) -> T + Send + 'static,
) -> CoreResult<T> {
    store(core)?;
    let core = core.clone();
    blocking(move || Ok(work(store(&core)?))).await
}

pub async fn key(core: &Arc<Core>, id: &str) -> Option<String> {
    let id = id.to_owned();
    on_store(core, move |store| store.key(&id))
        .await
        .ok()
        .flatten()
}

/// A chat started on a provider has its model's tool calls checked once.
pub fn chat_begun(core: &Arc<Core>, launch: &ChatLaunch) {
    let routed = launch
        .model_provider
        .as_deref()
        .and_then(|id| store(core).ok()?.find(id));
    if let (Some(provider), Some(model)) = (routed, launch.model.as_deref()) {
        let model = provider.api_model(&launch.provider, model).to_owned();
        checks::first_use(core, provider, &model, &launch.provider);
    }
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || crate::http::builder().timeout(CHECK_TIMEOUT))
        .map_err(|error| format!("no HTTP client: {error}"))
}

fn local_client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || {
        crate::http::builder().no_proxy().timeout(CHECK_TIMEOUT)
    })
    .map_err(|error| format!("no HTTP client: {error}"))
}

fn client_for(kind: Kind) -> Result<&'static Client, String> {
    match kind {
        Kind::Local => local_client(),
        Kind::Api | Kind::Plan => client(),
    }
}

fn check_failure(label: &str, status: StatusCode) -> Option<String> {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Some(format!("{label} did not accept that key"))
        }
        status if status.is_success() => None,
        status => Some(format!(
            "{label} could not check the key right now ({status})"
        )),
    }
}

async fn check_key(provider: &Provider, key: &str) -> CoreResult<()> {
    let spec = provider
        .key
        .as_ref()
        .ok_or_else(|| format!("{} needs no key", provider.label))?;
    let response = client()?
        .get(&spec.check)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| format!("Could not reach {} to check the key", provider.label))?;
    let status = response.status();
    if status == StatusCode::BAD_REQUEST && provider.gemini.is_some() {
        let said = response.text().await.unwrap_or_default();
        if said.contains("valid API key") {
            return Err(format!("{} did not accept that key", provider.label).into());
        }
    }
    match check_failure(&provider.label, status) {
        Some(failure) => Err(failure.into()),
        None => Ok(()),
    }
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ListedModel>,
}

#[derive(Deserialize)]
struct ListedModel {
    id: String,
}

enum Unlisted {
    Refused,
    Unreachable,
    Answered(StatusCode),
    NotAList,
}

async fn model_list(
    base_url: &str,
    key: Option<&str>,
    timeout: Duration,
    local: bool,
) -> Result<Vec<String>, Unlisted> {
    let http = if local { local_client() } else { client() };
    let mut request = http
        .map_err(|_| Unlisted::Unreachable)?
        .get(format!("{base_url}/models"))
        .timeout(timeout);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|_| Unlisted::Unreachable)?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Unlisted::Refused),
        status if !status.is_success() => return Err(Unlisted::Answered(status)),
        _ => {}
    }
    let list: ModelList = sikemux_base::json::response_json(response)
        .await
        .map_err(|_| Unlisted::NotAList)?;
    let unprefixed = |id: String| match id.strip_prefix("models/") {
        Some(name) => name.to_owned(),
        None => id,
    };
    Ok(list
        .data
        .into_iter()
        .map(|model| unprefixed(model.id))
        .collect())
}

/// What the provider serves, by its OpenAI-compatible model list. `None` when
/// it does not answer.
async fn listed_models(
    provider: &Provider,
    key: Option<&str>,
    timeout: Duration,
) -> Option<Vec<String>> {
    model_list(&provider.openai, key, timeout, provider.kind == Kind::Local)
        .await
        .ok()
}

/// Every provider, and whether it is connected. Local runners and drop-in
/// manifests on this host are probed freshly via `LocalModelWatcher`.
pub async fn list(core: &Arc<Core>) -> CoreResult<Vec<ModelProvider>> {
    let snapshot = core.workspaces().local_models.probe_now(core).await;
    list_with_snapshot(core, snapshot).await
}

async fn list_with_snapshot(
    core: &Arc<Core>,
    snapshot: super::local_models::LocalDiscoverySnapshot,
) -> CoreResult<Vec<ModelProvider>> {
    let (all, saved, feed, local_models) = on_store(core, |store| {
        (
            store.all(),
            store.connected(),
            store.feed(),
            store.all_local_models(),
        )
    })
    .await?;
    let mut listed = Vec::with_capacity(all.len());
    for provider in all {
        let models = if provider.kind == Kind::Local {
            local_models
                .get(&provider.id)
                .cloned()
                .or_else(|| snapshot.models.get(&provider.id).cloned())
        } else {
            None
        };
        let discovered_facts = store(core)
            .ok()
            .map(|s| s.discovered_model_facts(&provider.id));
        let connected = models.as_ref().is_some_and(|m| !m.is_empty())
            || snapshot.runner_meta.contains_key(&provider.id)
            || provider.custom
            || provider.org.is_some()
            || saved.contains(&provider.id);
        listed.push(entry(
            core,
            provider,
            connected,
            &feed,
            models,
            discovered_facts.as_ref(),
        ));
    }
    Ok(listed)
}

/// A connected provider as a lead is told of it: the agents that run on it and the models it
/// is known to serve, the ones checked to work first.
pub struct OnHand {
    pub id: String,
    pub kind: Kind,
    pub agents: Vec<String>,
    pub models: Vec<String>,
}

/// The connected providers, read from memory without blocking on dead ports.
/// Running local runners appear from the cached background probe.
pub fn on_hand(core: &Core, cwd: &Path) -> Vec<OnHand> {
    let Some(store) = core.workspaces().providers() else {
        return Vec::new();
    };
    core.workspaces().local_models.trigger_if_stale();
    let (saved, feed, local_models) = (store.connected(), store.feed(), store.all_local_models());
    let org = project_org(core, cwd);
    (store.all().into_iter())
        .filter(|provider| match &provider.org {
            Some(owner) => org.as_deref() == Some(owner.id.as_str()),
            None => {
                provider.custom
                    || saved.contains(&provider.id)
                    || (provider.kind == Kind::Local
                        && local_models
                            .get(&provider.id)
                            .is_some_and(|models| !models.is_empty()))
            }
        })
        .map(|provider| {
            let served = local_models.get(&provider.id).map(Vec::as_slice);
            let discovered_facts = store.discovered_model_facts(&provider.id);
            let mut checked: Vec<_> = (core.workspaces().model_checks.of(&provider))
                .into_iter()
                .filter(|(_, check)| check.works)
                .collect();
            sikemux_base::sort::by_key(&mut checked, |(_, check)| std::cmp::Reverse(check.at));
            let picked = choices(&provider, &feed, served, Some(&discovered_facts));
            let mut models: Vec<String> = checked.into_iter().map(|(model, _)| model).collect();
            for model in (picked.model.iter()).chain(picked.defaults.values()) {
                let model = api_model(model);
                if !models.iter().any(|known| known == model) {
                    models.push(model.to_owned());
                }
            }
            if let Some(served) = served {
                for model in served {
                    let model = api_model(model);
                    if !models.iter().any(|known| known == model) {
                        models.push(model.to_owned());
                    }
                }
            }
            OnHand {
                agents: providers::routed_agents()
                    .filter(|agent| provider.routes(agent))
                    .map(str::to_owned)
                    .collect(),
                id: provider.id.clone(),
                kind: provider.kind,
                models,
            }
        })
        .collect()
}

async fn served_models(core: &Arc<Core>, id: String) -> CoreResult<(Vec<String>, Choices)> {
    if let Some((at, models, choices)) = served_cache().locked().get(&id).cloned() {
        if at.elapsed() < SERVED_MODELS_TTL {
            return Ok((models, choices));
        }
    }
    let provider = keyed(core, &id)?;
    let key_id = id.clone();
    let (key, feed) = on_store(core, move |store| (store.key(&key_id), store.feed())).await?;
    let key = key.ok_or_else(|| format!("Connect {} first", provider.label))?;
    let models = listed_models(&provider, Some(&key), CHECK_TIMEOUT)
        .await
        .ok_or_else(|| format!("{} did not list its models", provider.label))?;
    let choices = choices(&provider, &feed, Some(&models), None);
    served_cache()
        .locked()
        .insert(id, (Instant::now(), models.clone(), choices.clone()));
    Ok((models, choices))
}

/// The connected providers `agent` can run on, each with the models it serves. A provider
/// that lists none is left out, unless the chat already runs on it. None for an agent that
/// picks its own models, whose own list is the whole menu.
pub async fn routes(core: &Arc<Core>, params: RoutesParams) -> CoreResult<Vec<ModelRoute>> {
    if providers::picks_own_models(&params.agent) {
        return Ok(Vec::new());
    }
    let snapshot = core.workspaces().local_models.snapshot();
    core.workspaces().local_models.trigger_if_stale();
    let listed = list_with_snapshot(core, snapshot).await?;
    let org = match &params.project {
        Some(project) => project_org(core, &core.workspaces().project_path(project)?),
        None => None,
    };
    let asking: Vec<_> = listed
        .into_iter()
        .filter(|provider| provider.connected && provider.agents.contains(&params.agent))
        .filter(|provider| match &provider.org {
            Some(owner) => org.as_deref() == Some(owner.id.as_str()),
            None => true,
        })
        .map(|provider| {
            let core = core.clone();
            sikemux_base::runtime::spawn_task_value(async move {
                match provider.models.clone() {
                    Some(models) => (provider, models),
                    None => {
                        let served = served_models(&core, provider.id.clone()).await.ok();
                        let mut provider = provider;
                        let models = match served {
                            Some((models, choices)) => {
                                provider.choices = choices;
                                models
                            }
                            None => Vec::new(),
                        };
                        (provider, models)
                    }
                }
            })
        })
        .collect();
    let mut routes = Vec::with_capacity(asking.len());
    for asked in asking {
        let Ok((provider, models)) = asked.await else {
            continue;
        };
        if models.is_empty() && params.current.as_deref() != Some(provider.id.as_str()) {
            continue;
        }
        let checks = store(core)
            .ok()
            .and_then(|store| store.find(&provider.id))
            .map(|known| {
                core.workspaces()
                    .model_checks
                    .of_for_agent(&known, &params.agent)
            })
            .unwrap_or(provider.checks);
        routes.push(ModelRoute {
            local: provider.kind == Kind::Local,
            facts: provider.choices.facts,
            works: (checks.into_iter())
                .map(|(model, check)| (model, check.works))
                .collect(),
            id: provider.id,
            label: provider.label,
            org: provider.org,
            models,
        });
    }
    Ok(routes)
}

/// The org whose keys may run at `path`, if any.
pub fn project_org(core: &Core, path: &Path) -> Option<String> {
    (core.workspace_above().project_org)(core, path)
}

/// Asks the provider whether `model` calls tools the way agents need, now.
pub async fn check(core: &Arc<Core>, params: CheckParams) -> CoreResult<Check> {
    let provider = known(core, &params.id)?;
    let key = match provider.key {
        Some(_) => Some(
            key(core, &params.id)
                .await
                .ok_or_else(|| format!("Connect {} first", provider.label))?,
        ),
        None => None,
    };
    Ok(core
        .workspaces()
        .model_checks
        .run(&provider, key.as_deref(), params.model.trim())
        .await?)
}

/// What helpers run on: workers started without a model named, and Claude Code's subagents.
pub async fn helper(core: &Arc<Core>) -> CoreResult<Option<Helper>> {
    on_store(core, Providers::helper).await
}

pub async fn set_helper(core: &Arc<Core>, params: HelperParams) -> CoreResult<()> {
    Ok(on_store(core, move |store| store.set_helper(params.helper.as_ref())).await??)
}

/// Saves the key once the provider accepts it. Agents already running keep
/// the environment they started with.
pub async fn connect(core: &Arc<Core>, params: ConnectParams) -> CoreResult<()> {
    let provider = own_keyed(core, &params.id)?;
    if provider.custom {
        return Err(format!("{} keeps the key it was added with", provider.label).into());
    }
    let key = params.key.trim().to_owned();
    if key.is_empty() {
        return Err("Paste the key first".into());
    }
    check_key(&provider, &resolved(key.clone()).await?).await?;
    forget_served_models(&provider.id);
    Ok(on_store(core, move |store| store.save_key(&provider.id, key)).await??)
}

/// The key itself, read from 1Password when what was entered is an `op://` reference.
pub async fn resolved(entered: String) -> CoreResult<String> {
    sikemux_base::runtime::spawn_blocking(move || sikemux_keychain::reference::resolve(&entered))
        .await
        .map_err(|error| CoreError::from(error.to_string()))?
        .map_err(CoreError::from)
}

pub async fn disconnect(core: &Arc<Core>, params: ProviderParams) -> CoreResult<()> {
    let provider = own_keyed(core, &params.id)?;
    if provider.custom {
        return Err(format!("Remove {} rather than disconnect it", provider.label).into());
    }
    forget_served_models(&provider.id);
    Ok(on_store(core, move |store| {
        sikemux_keychain::delete(KEY_SERVICE, &provider.id).map_err(|error| error.to_string())?;
        store.remember_key(&provider.id, None);
        store.set_connected(&provider.id, false)
    })
    .await??)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rejected_key_is_told_apart_from_a_provider_that_did_not_answer() {
        assert_eq!(check_failure("Baseten", StatusCode::OK), None);
        for rejected in [StatusCode::FORBIDDEN, StatusCode::UNAUTHORIZED] {
            assert!(check_failure("Groq", rejected)
                .is_some_and(|failure| failure.contains("did not accept")));
        }
        assert!(check_failure("Groq", StatusCode::BAD_GATEWAY)
            .is_some_and(|failure| failure.contains("could not check")));
    }
}
