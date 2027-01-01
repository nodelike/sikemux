use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::Value;
use sikemux_plugin_api::codehost::asks::Merge;
use sikemux_plugin_api::credential::{Acting, Ask, Credential};
use sikemux_plugin_api::{
    vault, FailureCategory, Plugin, PluginContext, PluginError, PluginResult, StreamSink,
};
use sikemux_process::sync::{Locked, Shared};
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;

use super::builtin;
use crate::remote_mcp::RemoteMcpManager;
use sikemux_core::server::plugins::{AgentTool, Gated, Manifest, PluginFailure};
use sikemux_view::plugins::Listed;

struct Loaded {
    plugin: Arc<dyn Plugin>,
    manifest: Manifest,
    context: Arc<PluginContext>,
    call_timeout: Duration,
}

const PLUGIN_THREADS: usize = 2;
const PLUGIN_MAX_BLOCKING_THREADS: usize = 8;
const PLUGIN_BLOCKING_KEEP_ALIVE: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const AGENT_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Plugins run on threads of their own, so one that blocks or spins starves
/// other plugins but never the terminals and agents on the core's runtime.
pub struct PluginHost {
    data_root: PathBuf,
    plugins: BTreeMap<String, Loaded>,
    remote_mcp: Arc<RemoteMcpManager>,
    runtime: Option<Runtime>,
    spawner: Handle,
    /// Switched off in Settings: still built in, but nothing reaches them.
    disabled: RwLock<HashSet<String>>,
    disabled_file: Option<PathBuf>,
    /// Each plugin's last answer for a set of remotes, kept for when it is slow to answer
    /// again, so an agent's tools do not come and go with a flaky check.
    offered_before: Mutex<OfferedBefore>,
}

/// Whether a plugin offered tools, by plugin id and the remotes it was asked about.
type OfferedBefore = HashMap<(String, Arc<[String]>), bool>;

const DISABLED_FILE: &str = "disabled.json";

impl PluginHost {
    pub fn with_builtins(data_root: &Path) -> std::io::Result<Self> {
        let mut host = Self::new(data_root, builtin::plugins(), CALL_TIMEOUT)?;
        host.disabled_file = Some(data_root.join(DISABLED_FILE));
        host.read_disabled();
        Ok(host)
    }

    fn new(
        data_root: &Path,
        plugins: Vec<Arc<dyn Plugin>>,
        default_call_timeout: Duration,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(PLUGIN_THREADS)
            .max_blocking_threads(PLUGIN_MAX_BLOCKING_THREADS)
            .thread_keep_alive(PLUGIN_BLOCKING_KEEP_ALIVE)
            .thread_name("sikemux-plugin")
            .enable_all()
            .build()?;
        let mut loaded = BTreeMap::new();
        for plugin in plugins {
            let manifest = match Manifest::from_json(plugin.manifest()) {
                Ok(manifest) => manifest,
                Err(error) => {
                    sikemux_hostkit::errln!("a built-in plugin failed to load: {error}");
                    continue;
                }
            };
            if loaded.contains_key(&manifest.id) {
                sikemux_hostkit::errln!(
                    "plugin {} is registered twice; keeping the first",
                    manifest.id
                );
                continue;
            }
            let context = Arc::new(
                PluginContext::new(data_root.join(&manifest.id)).on(runtime.handle().clone()),
            );
            let call_timeout = manifest
                .call_timeout_secs
                .map_or(default_call_timeout, Duration::from_secs);
            loaded.insert(
                manifest.id.clone(),
                Loaded {
                    plugin,
                    manifest,
                    context,
                    call_timeout,
                },
            );
        }
        let mut reserved_families: HashSet<String> = loaded
            .values()
            .filter_map(|item| item.manifest.family.as_ref().map(|f| f.name.clone()))
            .collect();
        for name in [
            "guide",
            "call",
            "browser",
            "sim",
            "desktop",
            "agent",
            "agents",
            "board",
            "memory",
            "mail",
            "microsoft",
            "m365",
            "web",
            "mod",
            "page",
            "vault",
            "git",
            "review",
            "task",
            "tasks",
            "trigger",
            "triggers",
            "skills",
            "theme",
            "sign_in",
            "ask",
            "decide",
            "why",
            "who_wrote",
            "workspace",
            "process",
            "setup",
            "ui",
            "app",
            "events",
        ] {
            reserved_families.insert(name.to_owned());
        }
        let remote_mcp = Arc::new(
            RemoteMcpManager::new(data_root, reserved_families).map_err(std::io::Error::other)?,
        );
        Ok(Self {
            data_root: data_root.to_path_buf(),
            plugins: loaded,
            remote_mcp,
            spawner: runtime.handle().clone(),
            runtime: Some(runtime),
            disabled: RwLock::default(),
            disabled_file: None,
            offered_before: Mutex::default(),
        })
    }

    fn get(&self, id: &str) -> Result<&Loaded, PluginFailure> {
        if !self.is_enabled(id) {
            return Err(failure(
                id,
                PluginError::new(
                    FailureCategory::Disabled,
                    format!("`{id}` is switched off in Settings"),
                ),
            ));
        }
        self.plugins.get(id).ok_or_else(|| {
            failure(
                id,
                PluginError::new(
                    FailureCategory::NotInstalled,
                    format!("no plugin named `{id}`"),
                ),
            )
        })
    }

    fn is_enabled(&self, id: &str) -> bool {
        !self.disabled.read_locked().contains(id)
    }

    pub fn set_disabled(&self, ids: Vec<String>) {
        if let Some(file) = &self.disabled_file {
            let written = serde_json::to_vec(&ids)
                .map_err(std::io::Error::from)
                .and_then(|bytes| {
                    if let Some(folder) = file.parent() {
                        std::fs::create_dir_all(folder)?;
                    }
                    sikemux_process::files::write_atomic(file, &bytes, false)
                });
            if let Err(error) = written {
                sikemux_hostkit::errln!("the switched-off plugins were not saved: {error}");
            }
        }
        self.keep_disabled(ids);
    }

    pub fn disabled(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.disabled.read_locked().iter().cloned().collect();
        ids.sort();
        ids
    }

    fn keep_disabled(&self, ids: Vec<String>) {
        *self.disabled.write_locked() = ids.into_iter().collect();
    }

    fn read_disabled(&self) {
        let Some(file) = &self.disabled_file else {
            return;
        };
        let ids = sikemux_process::files::read_or_set_aside(file, |bytes| {
            sikemux_base::json::from_slice::<Vec<String>>(bytes)
        })
        .unwrap_or_default();
        self.keep_disabled(ids);
    }

    pub fn offers_agent_tools(&self, id: &str) -> bool {
        self.plugins
            .get(id)
            .is_some_and(|loaded| !loaded.manifest.tools.is_empty())
            || self.remote_mcp.offers_agent_tools(id)
    }

    pub fn remote_listed(&self) -> Vec<Listed> {
        let disabled = self.disabled.read_locked().clone();
        self.remote_mcp.listed(&disabled)
    }

    pub fn remote_lookup(&self, named: &str) -> Option<(String, String)> {
        self.remote_mcp.lookup(named)
    }

    pub fn remote_names(&self) -> Vec<String> {
        self.remote_mcp.known_names()
    }

    pub fn configured_remotes(&self) -> Vec<(String, String)> {
        self.remote_mcp.configured_connectors()
    }

    pub fn is_remote_mcp(&self, id: &str) -> bool {
        self.remote_mcp.owns_plugin(id)
    }

    pub fn set_host_api_signer(
        &self,
        signer: Arc<dyn sikemux_core::server::plugins::HostApiSigner>,
    ) {
        self.remote_mcp.set_host_api_signer(signer);
    }

    pub fn remote_mail_accounts(
        &self,
        space_scope: Option<&sikemux_view::plugins::RemoteSpaceScope>,
    ) -> Vec<sikemux_core::server::plugins::ConnectedMailAccount> {
        self.remote_mcp
            .connected_mail_accounts(space_scope)
            .into_iter()
            .map(|account| {
                let label = account
                    .account_label
                    .filter(|s| !s.trim().is_empty())
                    .or(account.account_slug)
                    .unwrap_or_else(|| account.name.clone());
                sikemux_core::server::plugins::ConnectedMailAccount {
                    plugin_id: account.id,
                    slug: account.slug,
                    label,
                    space_scope: account.space_scope,
                }
            })
            .collect()
    }

    pub fn remote_m365_accounts(
        &self,
        space_scope: Option<&sikemux_view::plugins::RemoteSpaceScope>,
    ) -> Vec<sikemux_core::server::plugins::ConnectedM365Account> {
        self.remote_mcp
            .connected_m365_accounts(space_scope)
            .into_iter()
            .map(|account| {
                let label = account
                    .account_label
                    .filter(|s| !s.trim().is_empty())
                    .or(account.account_slug)
                    .unwrap_or_else(|| account.name.clone());
                sikemux_core::server::plugins::ConnectedM365Account {
                    plugin_id: account.id,
                    preset: account.preset.unwrap_or_else(|| "microsoft".to_owned()),
                    slug: account.slug,
                    label,
                    space_scope: account.space_scope,
                }
            })
            .collect()
    }

    pub async fn remote_fresh_access_token(
        &self,
        plugin_id: &str,
    ) -> Result<String, PluginFailure> {
        self.remote_mcp.fresh_access_token(plugin_id).await
    }

    pub async fn remote_force_refresh_access_token(
        &self,
        plugin_id: &str,
        failed_token: Option<&str>,
    ) -> Result<String, PluginFailure> {
        self.remote_mcp
            .force_refresh_access_token(plugin_id, failed_token)
            .await
    }

    pub fn remote_agent_tools(&self) -> Vec<Value> {
        let disabled = self.disabled.read_locked().clone();
        self.remote_mcp.agent_tools(&disabled)
    }

    pub fn remote_gated(&self, name: &str) -> Option<Gated> {
        let disabled = self.disabled.read_locked().clone();
        self.remote_mcp.gated(&disabled, name)
    }

    pub fn shell_variables(&self) -> Vec<String> {
        self.plugins
            .values()
            .flat_map(|loaded| loaded.manifest.environment.clone())
            .collect()
    }

    /// What the enabled plugins set for an agent or terminal started in `project`.
    pub fn agent_environment(&self, project: &Path) -> BTreeMap<String, String> {
        self.plugins
            .iter()
            .filter(|(id, _)| self.is_enabled(id))
            .flat_map(|(_, loaded)| loaded.plugin.agent_environment(&loaded.context, project))
            .collect()
    }

    fn enabled(&self) -> impl Iterator<Item = (&String, &Loaded)> {
        self.plugins.iter().filter(|(id, _)| self.is_enabled(id))
    }

    /// The first enabled plugin's credential for `ask.remote`, asked for the current caller.
    pub async fn credential(&self, ask: Ask) -> Result<Option<Credential>, PluginFailure> {
        let ask = Arc::new(ask);
        for (id, loaded) in self.enabled() {
            let plugin = Arc::clone(&loaded.plugin);
            let context = Arc::clone(&loaded.context);
            let ask = Arc::clone(&ask);
            let minted = self
                .run_for_caller("credential", loaded.call_timeout, async move {
                    plugin.credential(&context, &ask).await
                })
                .await
                .map_err(|error| failure(id, error))?;
            if minted.is_some() {
                return Ok(minted);
            }
        }
        Ok(None)
    }

    pub async fn revoke(&self, remote: &str, secret: String) -> Result<(), PluginFailure> {
        let Some((id, loaded)) = self
            .enabled()
            .find(|(_, loaded)| loaded.plugin.acts_as(&loaded.context, remote).is_some())
        else {
            return Ok(());
        };
        let plugin = Arc::clone(&loaded.plugin);
        let context = Arc::clone(&loaded.context);
        let remote = remote.to_owned();
        self.run_for_caller("revoke", loaded.call_timeout, async move {
            plugin.revoke(&context, &remote, &secret).await
        })
        .await
        .map_err(|error| failure(id, error))
    }

    pub async fn merge_as_agents(&self, remote: &str, merge: Merge) -> Result<bool, PluginFailure> {
        let Some((id, loaded)) = self
            .enabled()
            .find(|(_, loaded)| loaded.plugin.acts_as(&loaded.context, remote).is_some())
        else {
            return Ok(false);
        };
        let plugin = Arc::clone(&loaded.plugin);
        let context = Arc::clone(&loaded.context);
        let remote = remote.to_owned();
        self.run_for_caller("merge", loaded.call_timeout, async move {
            plugin.merge_as_agents(&context, &remote, merge).await
        })
        .await
        .map_err(|error| failure(id, error))
    }

    pub fn acts_as(&self, remote: &str) -> Option<Acting> {
        self.enabled()
            .find_map(|(_, loaded)| loaded.plugin.acts_as(&loaded.context, remote))
    }

    async fn run_for_caller<T: Send + 'static>(
        &self,
        method: &str,
        timeout: Duration,
        work: impl std::future::Future<Output = PluginResult<T>> + Send + 'static,
    ) -> PluginResult<T> {
        let caller = vault::caller().unwrap_or_default();
        let task = self.spawner.spawn(vault::as_caller(caller, work));
        let abort = task.abort_handle();
        match tokio::time::timeout(timeout, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(stopped)) => Err(PluginError::new(
                FailureCategory::Stopped,
                stopped.to_string(),
            )),
            Err(_) => {
                abort.abort();
                Err(PluginError::new(
                    FailureCategory::TimedOut,
                    format!("`{method}` did not answer within {}s", timeout.as_secs()),
                ))
            }
        }
    }

    /// Each plugin's sign-ins, for the account vault, with the folder the plugin keeps them in.
    pub fn vault_books(&self) -> Vec<(String, PathBuf, &'static dyn vault::Book)> {
        let mut books: Vec<(String, PathBuf, &'static dyn vault::Book)> = self
            .plugins
            .iter()
            .filter_map(|(id, loaded)| {
                let book = loaded.plugin.vault()?;
                Some((id.clone(), loaded.context.data_dir().to_path_buf(), book))
            })
            .collect();
        books.push((
            crate::remote_mcp::MANAGEMENT_PLUGIN_ID.to_owned(),
            self.data_root.clone(),
            &crate::remote_mcp::vault::VAULT_BOOK,
        ));
        books
    }

    pub fn manifests(&self) -> impl Iterator<Item = &Manifest> {
        self.plugins.values().map(|loaded| &loaded.manifest)
    }

    /// Every tool the loaded plugins offer agents, beside the plugin that answers
    /// it. When two plugins name the same tool, the first keeps it.
    pub fn agent_tools(&self) -> Vec<(&str, &AgentTool)> {
        self.tools_of(|id, _| self.is_enabled(id))
    }

    /// The tools an agent in a repository with these git remotes can use: only
    /// those of plugins that say they would work there.
    pub async fn agent_tools_for(&self, remotes: &[String]) -> Vec<(&str, &AgentTool)> {
        let remotes: Arc<[String]> = remotes.into();
        let checks: Vec<(&str, JoinHandle<PluginResult<bool>>)> = self
            .plugins
            .iter()
            .filter(|(id, loaded)| self.is_enabled(id) && !loaded.manifest.tools.is_empty())
            .map(|(id, loaded)| {
                let plugin = Arc::clone(&loaded.plugin);
                let context = Arc::clone(&loaded.context);
                let remotes = Arc::clone(&remotes);
                let check = self
                    .spawner
                    .spawn(async move { plugin.offers_agent_tools(&context, &remotes).await });
                (id.as_str(), check)
            })
            .collect();
        let mut offering = HashSet::new();
        for (id, mut check) in checks {
            let key = (id.to_string(), Arc::clone(&remotes));
            let answer = match tokio::time::timeout(AGENT_CHECK_TIMEOUT, &mut check).await {
                Ok(Ok(Ok(offers))) => Some(offers),
                Ok(_) => None,
                Err(_) => {
                    check.abort();
                    None
                }
            };
            let mut before = self.offered_before.locked();
            let offers = match answer {
                Some(offers) => {
                    before.insert(key, offers);
                    offers
                }
                None => before.get(&key).copied().unwrap_or(false),
            };
            if offers {
                offering.insert(id);
            }
        }
        self.tools_of(|id, tool| offering.contains(id) || (tool.always && self.is_enabled(id)))
    }

    fn tools_of(&self, include: impl Fn(&str, &AgentTool) -> bool) -> Vec<(&str, &AgentTool)> {
        let mut offered: Vec<(&str, &AgentTool)> = Vec::new();
        for (id, loaded) in &self.plugins {
            for tool in &loaded.manifest.tools {
                if include(id, tool) && offered.iter().all(|(_, kept)| kept.name != tool.name) {
                    offered.push((id.as_str(), tool));
                }
            }
        }
        offered
    }

    pub fn agent_tool(&self, name: &str) -> Option<(&str, &AgentTool)> {
        self.agent_tools()
            .into_iter()
            .find(|(_, tool)| tool.name == name)
    }

    /// Runs a tool by the name an agent knows it by. A plugin method that no
    /// tool names cannot be reached this way, nor can one the person approves.
    pub async fn call_agent_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<Value, PluginFailure> {
        if let Some((plugin, tool)) = self.agent_tool(name) {
            if tool.approve.is_some() {
                return Err(PluginFailure::new(
                    plugin,
                    FailureCategory::own("other"),
                    format!("`{name}` runs only once the person approves it"),
                ));
            }
            let (plugin, method) = (plugin.to_owned(), tool.method.clone());
            return self.call(&plugin, &method, arguments).await;
        }
        let disabled = self.disabled.read_locked().clone();
        let remote = Arc::clone(&self.remote_mcp);
        let owned_name = name.to_owned();
        let task = self.spawner.spawn(async move {
            remote
                .call_agent_tool(&disabled, &owned_name, arguments)
                .await
        });
        match tokio::time::timeout(CALL_TIMEOUT, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(stopped)) => Err(PluginFailure::new(
                "sikemux",
                FailureCategory::Stopped,
                stopped.to_string(),
            )),
            Err(_) => Err(PluginFailure::new(
                "sikemux",
                FailureCategory::TimedOut,
                format!("`{name}` did not answer within {}s", CALL_TIMEOUT.as_secs()),
            )),
        }
    }

    pub async fn call(
        &self,
        id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, PluginFailure> {
        if self.remote_mcp.owns_plugin(id) {
            if id != crate::remote_mcp::MANAGEMENT_PLUGIN_ID && !self.is_enabled(id) {
                return Err(failure(
                    id,
                    PluginError::new(
                        FailureCategory::Disabled,
                        format!("`{id}` is switched off in Settings"),
                    ),
                ));
            }
            let remote = Arc::clone(&self.remote_mcp);
            let owned_id = id.to_owned();
            let owned_method = method.to_owned();
            let task = self
                .spawner
                .spawn(async move { remote.call(&owned_id, &owned_method, params).await });
            return match tokio::time::timeout(CALL_TIMEOUT, task).await {
                Ok(Ok(result)) => result,
                Ok(Err(stopped)) => Err(PluginFailure::new(
                    id,
                    FailureCategory::Stopped,
                    stopped.to_string(),
                )),
                Err(_) => Err(PluginFailure::new(
                    id,
                    FailureCategory::TimedOut,
                    format!(
                        "`{method}` did not answer within {}s",
                        CALL_TIMEOUT.as_secs()
                    ),
                )),
            };
        }
        let loaded = self.get(id)?;
        let plugin = Arc::clone(&loaded.plugin);
        let context = Arc::clone(&loaded.context);
        let owned_method = method.to_owned();
        self.run_for_caller(method, loaded.call_timeout, async move {
            plugin.call(&context, &owned_method, params).await
        })
        .await
        .map_err(|error| failure(id, error))
    }

    /// Runs a stream until it ends. Dropping the future stops it.
    pub async fn stream(
        &self,
        id: &str,
        method: &str,
        params: Value,
        sink: StreamSink,
    ) -> Result<(), PluginFailure> {
        if self.remote_mcp.owns_plugin(id) {
            if !self.is_enabled(id) {
                return Err(failure(
                    id,
                    PluginError::new(
                        FailureCategory::Disabled,
                        format!("`{id}` is switched off in Settings"),
                    ),
                ));
            }
            let remote = Arc::clone(&self.remote_mcp);
            let owned_id = id.to_owned();
            let owned_method = method.to_owned();
            let task = self
                .spawner
                .spawn(async move { remote.stream(&owned_id, &owned_method, params, sink).await });
            let _stopping = StopOnDrop(task.abort_handle());
            return match task.await {
                Ok(Err(error)) if error.category == FailureCategory::StreamClosed => Ok(()),
                Ok(result) => result,
                Err(stopped) => Err(PluginFailure::new(
                    id,
                    FailureCategory::Stopped,
                    stopped.to_string(),
                )),
            };
        }
        let loaded = self.get(id)?;
        let plugin = Arc::clone(&loaded.plugin);
        let context = Arc::clone(&loaded.context);
        let method = method.to_owned();
        let caller = vault::caller().unwrap_or_default();
        let task = self.spawner.spawn(vault::as_caller(caller, async move {
            plugin.stream(&context, &method, params, sink).await
        }));
        let _stopping = StopOnDrop(task.abort_handle());
        let outcome = match task.await {
            Ok(Err(error)) if error.category == FailureCategory::StreamClosed => Ok(()),
            Ok(result) => result,
            Err(stopped) => Err(PluginError::new(
                FailureCategory::Stopped,
                stopped.to_string(),
            )),
        };
        outcome.map_err(|error| failure(id, error))
    }
}

fn failure(plugin: &str, error: PluginError) -> PluginFailure {
    PluginFailure {
        plugin: plugin.to_owned(),
        category: error.category,
        message: error.message,
        status: error.status,
    }
}

struct StopOnDrop(tokio::task::AbortHandle);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
