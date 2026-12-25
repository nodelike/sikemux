//! The contract between Sikemux and a plugin, which is compiled into the core.
//! Every exchange with the host is a method name and JSON, so the mods bridge
//! and agent tools reach a plugin's methods by name.

pub mod account;
pub mod codehost;
pub mod credential;
mod error;
pub mod http;
pub mod images;
pub mod json;
pub mod network;
pub mod oauth;
pub mod ratelimit;
pub mod service;
pub mod signin;
pub mod store;
pub mod terminal;
pub mod vault;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::de::DeserializeOwned;
use serde_json::Value;

pub use error::{FailureCategory, PluginError, PluginResult};
pub use service::{Service, ServiceError, ServiceResult};
pub use signin::{SignInStatus, SignedInAs};
pub use sikemux_base::cut;
pub use sikemux_base::http::Unreachable;

pub type PluginFuture<'a, T> = Pin<Box<dyn Future<Output = PluginResult<T>> + Send + 'a>>;

/// What `plugin!` writes for a plugin.
pub trait Manifested {
    fn manifest(&self) -> &str;
}

/// A plugin's entry point and its struct, from the `manifest.json` beside its
/// sources, with any fields it keeps of its own.
#[macro_export]
macro_rules! plugin {
    ($name:ident $(, $field:ident: $kind:ty = $value:expr)* $(,)?) => {
        pub fn plugin() -> std::sync::Arc<dyn $crate::Plugin> {
            std::sync::Arc::new($name {
                $($field: $value,)*
            })
        }

        struct $name {
            $($field: $kind,)*
        }

        impl $crate::Manifested for $name {
            fn manifest(&self) -> &str {
                include_str!("../manifest.json")
            }
        }
    };
}

pub trait Plugin: Manifested + Send + Sync {
    fn call<'a>(
        &'a self,
        ctx: &'a PluginContext,
        method: &'a str,
        params: Value,
    ) -> PluginFuture<'a, Value>;

    /// Runs until the stream is finished. The host stops a stream by dropping
    /// this future, so a plugin never needs its own cancellation bookkeeping.
    fn stream<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        method: &'a str,
        _params: Value,
        _sink: StreamSink,
    ) -> PluginFuture<'a, ()> {
        Box::pin(async move { Err(PluginError::unknown_method(method)) })
    }

    /// Whether an agent working in a repository with these git remote URLs
    /// should be offered this plugin's tools. Asked once when the agent starts,
    /// so a plugin that cannot work there costs the agent nothing.
    fn offers_agent_tools<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        _remotes: &'a [String],
    ) -> PluginFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    /// Variables every agent and terminal started in `project` gets, unless
    /// its launch sets them already. Asked as each one starts, so it must
    /// answer at once.
    fn agent_environment(&self, _ctx: &PluginContext, _project: &Path) -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    /// A short-lived credential for one command against `ask.remote`, or None when this plugin
    /// has no identity of the agents' own there. Only the core asks, never a mod or an agent.
    fn credential<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        _ask: &'a credential::Ask,
    ) -> PluginFuture<'a, Option<credential::Credential>> {
        Box::pin(async { Ok(None) })
    }

    /// Ends a credential `credential` handed out for `remote` before it expires.
    fn revoke<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        _remote: &'a str,
        _secret: &'a str,
    ) -> PluginFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Merges a pull request in `remote` as the agents' own identity, with a credential that
    /// never leaves the plugin. False when this plugin has no such identity there.
    fn merge_as_agents<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        _remote: &'a str,
        _merge: codehost::asks::Merge,
    ) -> PluginFuture<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Who the core pushes to `remote` as, when this plugin can push there. Asked on hot paths,
    /// so it answers from what it has, never the network.
    fn acts_as(&self, _ctx: &PluginContext, _remote: &str) -> Option<credential::Acting> {
        None
    }

    /// Where the plugin keeps its sign-ins, for the account vault. None keeps them out of it.
    fn vault(&self) -> Option<&'static dyn vault::Book> {
        None
    }
}

pub struct PluginContext {
    data_dir: PathBuf,
    runtime: Option<tokio::runtime::Handle>,
}

impl PluginContext {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            runtime: None,
        }
    }

    /// Work the plugin starts by itself runs on `runtime`, the plugins' own threads.
    pub fn on(mut self, runtime: tokio::runtime::Handle) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// Starts work that outlives the call that started it, such as a refresh a cached answer
    /// asked for. Dropped when there is no runtime to run it.
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let runtime = self
            .runtime
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok());
        if let Some(runtime) = runtime {
            runtime.spawn(work);
        }
    }

    /// A directory only this plugin writes to. It may not exist yet.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

type Deliver = Box<dyn Fn(Value) -> bool + Send + Sync>;

pub struct StreamSink(Deliver);

impl StreamSink {
    pub fn new(deliver: impl Fn(Value) -> bool + Send + Sync + 'static) -> Self {
        Self(Box::new(deliver))
    }

    pub fn send(&self, item: Value) -> PluginResult<()> {
        if (self.0)(item) {
            Ok(())
        } else {
            Err(PluginError::stream_closed())
        }
    }
}

pub fn params<T: DeserializeOwned>(params: Value) -> PluginResult<T> {
    Ok(serde_json::from_value(params)?)
}

pub fn reply<T: serde::Serialize>(value: T) -> PluginResult<Value> {
    serde_json::to_value(value)
        .map_err(|error| PluginError::new(FailureCategory::Internal, error.to_string()))
}

/// Waits for a call's work and hands back what it found as JSON.
pub async fn answer<T: serde::Serialize, E: Into<PluginError>>(
    work: impl Future<Output = Result<T, E>>,
) -> PluginResult<Value> {
    reply(work.await.map_err(Into::into)?)
}

/// Boxes `answer(work)` so a `match` over plugin methods stays a single `.await` point.
pub fn boxed_answer<'a, T: serde::Serialize + 'a, E: Into<PluginError> + 'a>(
    work: impl Future<Output = Result<T, E>> + Send + 'a,
) -> PluginFuture<'a, Value> {
    Box::pin(answer(work))
}
