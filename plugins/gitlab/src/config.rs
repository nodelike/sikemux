use std::path::Path;

use sikemux_plugin_api::keychain_service;
use sikemux_plugin_api::store::{self, Secrets};
pub use sikemux_plugin_api::store::{
    same_server, HostAccount as Account, HostConfig as GitlabConfig,
};
use sikemux_plugin_api::vault::Listed;

use crate::error::GitlabResult;

pub const KEYCHAIN: Secrets = Secrets::new(keychain_service!("sikemux-gitlab-token"));
pub const GITLAB_COM: &str = "gitlab.com";

pub fn load(data_dir: &Path) -> GitlabResult<GitlabConfig> {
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
    fn gitlab_com_and_every_signed_in_server_count_as_gitlab() {
        let mut config = GitlabConfig::default();
        assert_eq!(config.hosts(&[GITLAB_COM]), ["gitlab.com"]);
        config.upsert(account("gitlab.acme.dev", 1));
        config.upsert(account("gitlab.com", 2));
        assert_eq!(
            config.hosts(&[GITLAB_COM]),
            ["gitlab.com", "gitlab.acme.dev"]
        );
    }

    #[test]
    fn a_server_is_the_same_whichever_port_is_named() {
        assert!(same_server("git.acme.dev:8443", "git.acme.dev"));
        assert!(same_server("GitLab.com", "gitlab.com"));
        assert!(!same_server("gitlab.acme.dev", "gitlab.com"));
        let mut config = GitlabConfig::default();
        config.upsert(account("gitlab.com", 1));
        config.upsert(account("git.acme.dev:8443", 2));
        assert_eq!(
            config.account_on("git.acme.dev").map(|a| a.id),
            Some("git.acme.dev:8443#2".to_string())
        );
        assert!(config.account_on("gitlab.acme.dev").is_none());
    }

    #[test]
    fn the_keychain_name_holds_no_hash() {
        assert_eq!(
            account("gitlab.acme.dev", 9).keychain_account(),
            "gitlab.acme.dev.9"
        );
    }
}
