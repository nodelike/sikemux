use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatDriver {
    Claude,
    Codex,
    Muse,
    Pi,
    Opencode,
    Acp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogAgent {
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub about: String,
    pub command: String,
    pub brand: String,
    pub maker: Option<String>,
    pub featured: bool,
    pub accounts: bool,
    #[serde(default)]
    pub accounts_by_hand: bool,
    #[serde(default)]
    pub account_variable: Option<String>,
    pub usage: bool,
    #[serde(default)]
    pub free_models: bool,
    pub deletable_chats: bool,
    pub resumes_by_path: bool,
    pub relocatable_sessions: bool,
    pub bypass: bool,
    pub terminal_bypass: bool,
    #[serde(default)]
    pub auto: bool,
    pub commit_models: Vec<String>,
    pub efforts: Vec<String>,
    pub install: Option<String>,
    pub login: Option<Vec<String>>,
    pub chat: Option<ChatDriver>,
    #[serde(default)]
    pub custom: bool,
    #[serde(default)]
    pub args: Vec<String>,
}

impl CatalogAgent {
    pub fn can_skip_asking(&self, terminal: bool) -> bool {
        if terminal {
            self.terminal_bypass
        } else {
            self.bypass
        }
    }
}
