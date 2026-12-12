use std::path::Path;

use sikemux_plugin_api::keychain_service;
use sikemux_plugin_api::store::{self, Secrets};
pub use sikemux_plugin_api::store::{
    same_server, HostAccount as Account, HostConfig as ForgejoConfig,
};
use sikemux_plugin_api::vault::Listed;

use crate::error::ForgejoResult;

pub const KEYCHAIN: Secrets = Secrets::new(keychain_service!("sikemux-forgejo-token"));

pub const CODEBERG: &str = "codeberg.org";
pub const PUBLIC: [&str; 2] = [CODEBERG, "gitea.com"];

pub fn load(data_dir: &Path) -> ForgejoResult<ForgejoConfig> {
    Ok(store::load(data_dir)?)
}

pub static BOOK: Listed<Account> = Listed::accounts(KEYCHAIN);

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_plugin_api::store::Accounts;

    fn account(host: &str, id: u64) -> Account {
        Account {
            id: Account::id_for(host, id),
            host: host.into(),
            login: format!("user{id}"),
            display_name: None,
            avatar_url: None,
        }
    }

    #[test]
    fn the_public_servers_and_every_signed_in_one_count_as_forgejo() {
        let mut config = ForgejoConfig::default();
        assert_eq!(config.hosts(&PUBLIC), ["codeberg.org", "gitea.com"]);
        config.upsert(account("git.acme.dev:8443", 1));
        config.upsert(account("codeberg.org", 2));
        assert_eq!(
            config.hosts(&PUBLIC),
            ["codeberg.org", "gitea.com", "git.acme.dev:8443"]
        );
        assert_eq!(
            config.account_on("git.acme.dev").map(|a| a.id),
            Some("git.acme.dev:8443#1".to_string())
        );
    }
}
