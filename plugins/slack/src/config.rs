// The Slack workspaces signed in here. Each workspace's token lives in the
// Keychain; the file beside it only says which workspaces there are, who is
// signed in to each, and which one a call uses when it names none.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sikemux_plugin_api::keychain_service;
use sikemux_plugin_api::store::{self, Secrets, WorkspaceBook};
use sikemux_plugin_api::vault::Listed;

use crate::error::SlackResult;

pub const KEYCHAIN: Secrets = Secrets::new(keychain_service!("sikemux-slack-token"));

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub domain: String,
    pub user_id: String,
    pub user: String,
}

pub type SlackConfig = WorkspaceBook<Workspace>;

impl store::Account for Workspace {
    fn id(&self) -> &str {
        &self.id
    }
}

pub fn by_domain<'a>(config: &'a SlackConfig, domain: &str) -> Option<&'a Workspace> {
    config
        .workspaces
        .iter()
        .find(|workspace| workspace.domain.eq_ignore_ascii_case(domain))
}

pub fn load(data_dir: &Path) -> SlackResult<SlackConfig> {
    Ok(store::load(data_dir)?)
}

impl sikemux_plugin_api::vault::Listing for Workspace {
    fn secret_account(&self) -> Option<String> {
        Some(self.id.clone())
    }

    fn label(&self) -> String {
        format!("{} on {}", self.user, self.name)
    }
}

pub static BOOK: Listed<Workspace> = Listed::workspaces(KEYCHAIN);

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(id: &str, domain: &str) -> Workspace {
        Workspace {
            id: id.into(),
            name: id.into(),
            domain: domain.into(),
            user_id: "U1".into(),
            user: "alex".into(),
        }
    }

    #[test]
    fn links_find_their_workspace_by_address() {
        let config = SlackConfig {
            workspaces: vec![
                workspace("T1", "acme.slack.com"),
                workspace("T2", "northstar.slack.com"),
            ],
            default: Some("T1".into()),
        };
        assert_eq!(
            by_domain(&config, "Northstar.slack.com").map(|w| w.id.as_str()),
            Some("T2")
        );
    }
}
