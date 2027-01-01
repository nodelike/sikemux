//! The built-in plugins in the core's own process, the one place they run, so
//! the window, agents and the board share one set of sign-ins and what the
//! board does on code hosts and trackers goes on while the app is closed.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde_json::{json, Value};
use sikemux_core::server::plugins::{
    AgentTool, Answer, Gated, HostApiSigner, Listing, Manifest, Plugins, Provided, Sink, ToolFamily,
};
use sikemux_plugin_api::codehost::asks::Merge;
use sikemux_plugin_api::credential::{Acting, Ask, Credential};
use sikemux_plugin_api::{vault, StreamSink};
use sikemux_process::user_environment::UserEnvironment;

use super::host::PluginHost;

impl Plugins for PluginHost {
    fn manifests(&self) -> Vec<&Manifest> {
        self.manifests().collect()
    }

    fn set_disabled(&self, ids: Vec<String>) {
        self.set_disabled(ids);
    }

    fn disabled(&self) -> Vec<String> {
        self.disabled()
    }

    fn relay_sign_in(&self, landed: &str) -> Result<(), String> {
        sikemux_loopback::relay(landed).map_err(|error| error.0)
    }

    fn offers_agent_tools(&self, plugin: &str) -> bool {
        self.offers_agent_tools(plugin)
    }

    fn agent_environment(&self, project: &Path) -> BTreeMap<String, String> {
        self.agent_environment(project)
    }

    fn call<'a>(&'a self, plugin: &'a str, method: &'a str, params: Value) -> Answer<'a, Value> {
        Box::pin(async move { self.call(plugin, method, params).await })
    }

    fn stream<'a>(
        &'a self,
        plugin: &'a str,
        method: &'a str,
        params: Value,
        sink: Sink,
    ) -> Answer<'a, ()> {
        Box::pin(async move {
            PluginHost::stream(self, plugin, method, params, StreamSink::new(sink)).await
        })
    }

    fn agent_tools<'a>(&'a self, remotes: &'a [String]) -> Listing<'a> {
        Box::pin(async move {
            let families: HashMap<&str, &ToolFamily> = self
                .manifests()
                .filter_map(|manifest| Some((manifest.id.as_str(), manifest.family.as_ref()?)))
                .collect();
            let mut tools = describe(self.agent_tools_for(remotes).await, &families);
            tools.extend(self.remote_agent_tools());
            tools
        })
    }

    fn gated(&self, name: &str) -> Option<Gated> {
        if let Some((plugin, tool)) = self.agent_tool(name) {
            return Some(Gated {
                plugin: plugin.to_owned(),
                method: tool.method.clone(),
                check: tool.approve.as_ref()?.check.clone(),
                bypass_in_yolo: false,
            });
        }
        self.remote_gated(name)
    }

    fn call_agent_tool<'a>(&'a self, name: &'a str, arguments: Value) -> Answer<'a, Value> {
        Box::pin(async move { self.call_agent_tool(name, arguments).await })
    }

    fn credential<'a>(&'a self, ask: Ask) -> Answer<'a, Option<Credential>> {
        Box::pin(async move { PluginHost::credential(self, ask).await })
    }

    fn revoke<'a>(&'a self, remote: &'a str, secret: String) -> Answer<'a, ()> {
        Box::pin(async move { PluginHost::revoke(self, remote, secret).await })
    }

    fn merge_as_agents<'a>(&'a self, remote: &'a str, merge: Merge) -> Answer<'a, bool> {
        Box::pin(async move { PluginHost::merge_as_agents(self, remote, merge).await })
    }

    fn acts_as(&self, remote: &str) -> Option<Acting> {
        PluginHost::acts_as(self, remote)
    }

    fn vault_books(&self) -> Vec<(String, PathBuf, &'static dyn vault::Book)> {
        PluginHost::vault_books(self)
    }

    fn remote_listed<'a>(
        &'a self,
        _setting_up: bool,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Vec<sikemux_view::plugins::Listed>> + Send + 'a>,
    > {
        Box::pin(async move { PluginHost::remote_listed(self) })
    }

    fn remote_lookup(&self, named: &str) -> Option<(String, String)> {
        PluginHost::remote_lookup(self, named)
    }

    fn remote_names(&self) -> Vec<String> {
        PluginHost::remote_names(self)
    }

    fn configured_remotes(&self) -> Vec<(String, String)> {
        PluginHost::configured_remotes(self)
    }

    fn is_remote_mcp(&self, plugin: &str) -> bool {
        PluginHost::is_remote_mcp(self, plugin)
    }

    fn set_host_api_signer(&self, signer: Arc<dyn HostApiSigner>) {
        PluginHost::set_host_api_signer(self, signer);
    }

    fn remote_mail_accounts(
        &self,
        space_scope: Option<&sikemux_view::plugins::RemoteSpaceScope>,
    ) -> Vec<sikemux_core::server::plugins::ConnectedMailAccount> {
        PluginHost::remote_mail_accounts(self, space_scope)
    }

    fn remote_m365_accounts(
        &self,
        space_scope: Option<&sikemux_view::plugins::RemoteSpaceScope>,
    ) -> Vec<sikemux_core::server::plugins::ConnectedM365Account> {
        PluginHost::remote_m365_accounts(self, space_scope)
    }

    fn remote_fresh_access_token<'a>(&'a self, plugin_id: &'a str) -> Answer<'a, String> {
        Box::pin(async move { PluginHost::remote_fresh_access_token(self, plugin_id).await })
    }

    fn remote_force_refresh_access_token<'a>(
        &'a self,
        plugin_id: &'a str,
        failed_token: Option<&'a str>,
    ) -> Answer<'a, String> {
        Box::pin(async move {
            PluginHost::remote_force_refresh_access_token(self, plugin_id, failed_token).await
        })
    }
}

fn describe(tools: Vec<(&str, &AgentTool)>, families: &HashMap<&str, &ToolFamily>) -> Vec<Value> {
    tools
        .into_iter()
        .map(|(plugin, tool)| {
            json!({
                "plugin": plugin,
                "name": tool.name,
                "method": tool.method,
                "description": tool.description,
                "properties": tool.properties,
                "required": tool.required,
                "family": families.get(plugin),
            })
        })
        .collect()
}

static SHELL_VARIABLES: OnceLock<Vec<String>> = OnceLock::new();

/// What the core's children get on top of its own environment: what the
/// window gives its children, plus every variable a plugin reads that the
/// person's shell sets and the core was not started with.
fn core_environment() -> UserEnvironment {
    let mut environment = crate::environment::user_environment();
    let shell = sikemux_process::user_shell::login_shell_environment();
    for name in SHELL_VARIABLES.get().into_iter().flatten() {
        if std::env::var_os(name).is_some() {
            continue;
        }
        if let Some(value) = shell.get(name) {
            environment
                .variables
                .entry(name.clone())
                .or_insert_with(|| value.clone());
        }
    }
    environment
}

/// The plugins for the core, which keep their sign-ins under `data_dir` as
/// the app always has, after giving the core the environment they read.
pub fn provide_to_core(data_dir: &Path) -> Option<Provided> {
    crate::install_tls_crypto();
    let plugins = match PluginHost::with_builtins(&data_dir.join("plugins")) {
        Ok(host) => {
            let _ = SHELL_VARIABLES.set(host.shell_variables());
            #[cfg(feature = "stand-in-sign-ins")]
            let host = super::stand_in::StandIn::over(host);
            let plugins: Box<dyn Plugins> = Box::new(host);
            Some(Provided(Box::leak(plugins)))
        }
        Err(error) => {
            sikemux_hostkit::errln!("sikemux core: the built-in plugins did not load: {error}");
            None
        }
    };
    sikemux_process::user_environment::provide(
        core_environment,
        sikemux_process::user_shell::login_shell_generation,
    );
    plugins
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tools_mcp` routes an agent's call by these fields, from another process.
    #[test]
    fn a_listed_tool_names_the_plugin_that_answers_it() {
        let tool: AgentTool = serde_json::from_value(json!({
            "name": "github_runs", "method": "runs", "description": "Runs.",
        }))
        .expect("a tool");
        let listed = describe(vec![("sikemux.github", &tool)], &HashMap::new());
        assert_eq!(listed[0]["plugin"], "sikemux.github");
        assert_eq!(listed[0]["name"], "github_runs");
        assert_eq!(listed[0]["method"], "runs");
    }

    #[tokio::test]
    #[cfg(feature = "aws")]
    async fn aws_route53_upsert_is_gated_while_reads_stay_ungated() {
        let data = tempfile::tempdir().expect("tempdir");
        let host = PluginHost::with_builtins(data.path()).expect("plugin runtime starts");

        assert!(Plugins::gated(&host, "aws_route53_zones").is_none());
        assert!(Plugins::gated(&host, "aws_route53_records").is_none());

        let gated = Plugins::gated(&host, "aws_route53_upsert").expect("upsert must be gated");
        assert_eq!(gated.plugin, "sikemux.aws");
        assert_eq!(gated.method, "agentRoute53Upsert");
        assert_eq!(gated.check, "agentRoute53UpsertCheck");

        let err = host
            .call_agent_tool("aws_route53_upsert", json!({}))
            .await
            .expect_err("direct call to gated tool must fail");
        assert!(
            err.message.contains("approves"),
            "unexpected error: {}",
            err.message
        );
    }
}
