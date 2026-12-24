//! What the core keeps of pairing, the account, the vault, sharing and notifying, and how the rest reads it.

use std::path::Path;
use std::sync::Arc;

use super::{account, join, notify, registry, remote, share, vault, Core};

pub struct RemoteFields {
    /// Simultaneous multi-server registry (`0..N` isolated `ServerContext` planes).
    pub servers: Arc<registry::ServerRegistry>,
    /// Primary `ServerContext` (same `Arc` as the startup primary in `servers`) so existing
    /// single-server `RemoteParts::{remote, account, shares}` borrow directly with zero friction.
    pub primary: Arc<registry::ServerContext>,
    /// The account's vault of sign-ins, as this host holds it.
    pub vault: vault::Vault,
    pub notify: notify::Notifier,
    pub joins: join::Joins,
    pub remote_above: super::remote_above::RemoteAbove,
}

impl RemoteFields {
    pub fn new(
        data_dir: Option<&Path>,
        default_api_override: Option<&str>,
        remote_above: super::remote_above::RemoteAbove,
    ) -> Self {
        let servers = Arc::new(registry::ServerRegistry::new(
            data_dir,
            default_api_override,
        ));
        let primary = servers.primary();
        Self {
            servers,
            primary,
            vault: vault::Vault::default(),
            notify: notify::Notifier::default(),
            joins: join::Joins::default(),
            remote_above,
        }
    }
}

pub trait RemoteParts {
    fn servers(&self) -> &Arc<registry::ServerRegistry>;
    fn remote(&self) -> &remote::Remote;
    fn vault(&self) -> &vault::Vault;
    fn notify(&self) -> &notify::Notifier;
    fn shares(&self) -> &share::Shares;
    fn account(&self) -> &account::Account;
    fn joins(&self) -> &join::Joins;
    fn remote_above(&self) -> &super::remote_above::RemoteAbove;
}

impl RemoteParts for Core {
    fn servers(&self) -> &Arc<registry::ServerRegistry> {
        &self.kept::<RemoteFields>().servers
    }

    fn remote(&self) -> &remote::Remote {
        &self.kept::<RemoteFields>().primary.remote
    }

    fn vault(&self) -> &vault::Vault {
        &self.kept::<RemoteFields>().vault
    }

    fn notify(&self) -> &notify::Notifier {
        &self.kept::<RemoteFields>().notify
    }

    fn shares(&self) -> &share::Shares {
        &self.kept::<RemoteFields>().primary.shares
    }

    fn account(&self) -> &account::Account {
        &self.kept::<RemoteFields>().primary.account
    }

    fn joins(&self) -> &join::Joins {
        &self.kept::<RemoteFields>().joins
    }

    fn remote_above(&self) -> &super::remote_above::RemoteAbove {
        &self.kept::<RemoteFields>().remote_above
    }
}
