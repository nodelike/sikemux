// The Bitbucket accounts signed in here. Each account's secret, an OAuth
// refresh token or an API token, lives in the Keychain; the file beside it
// only says which accounts there are, how each signed in, and which one a
// project uses when it names none.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sikemux_plugin_api::keychain_service;
use sikemux_plugin_api::store::{self, AccountBook, Secrets};

use crate::error::BitbucketResult;

pub const KEYCHAIN: Secrets = Secrets::new(keychain_service!("sikemux-bitbucket-token"));

pub use sikemux_plugin_api::codehost::SignedInWith as Method;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub login: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub method: Method,
    #[serde(default)]
    pub email: Option<String>,
}

impl Account {
    pub fn keychain_account(&self) -> String {
        let kind = match self.method {
            Method::Oauth => "oauth",
            Method::Token => "token",
        };
        format!("{kind}:{}", self.id)
    }
}

pub type BitbucketConfig = AccountBook<Account>;

impl store::Account for Account {
    fn id(&self) -> &str {
        &self.id
    }
}

pub fn load(data_dir: &Path) -> BitbucketResult<BitbucketConfig> {
    Ok(store::load(data_dir)?)
}

impl sikemux_plugin_api::vault::Listing for Account {
    fn secret_account(&self) -> Option<String> {
        Some(self.keychain_account())
    }

    fn label(&self) -> String {
        self.login.clone()
    }
}
