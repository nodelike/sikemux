use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Topic {
    Activity,
    AgentAccounts,
    AgentSignIn,
    AgentStatus,
    Boards,
    Git,
    Ports,
    Runs,
    Shares,
    Skills,
    Tasks,
    Trust,
    Usage,
    Ssh,
    Plugins,
    Questions,
    Account,
    Hosts,
    Outside,
    Lsp,
    Preferences,
    Drafts,
    CodeHost,
    Files,
    Update,
    Stash,
    Memory,
    Playbook,
    Pages,
    Mods,
    ModData,
    Stopping,
    HandingOver,
    HostStats,
    Vault,
    Catalog,
    Batons,
    BugReports,
    SwarmSafety,
    Tailscale,
    Thoughts,
    #[serde(other)]
    Unknown,
}

impl Topic {
    pub fn to_json(self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    pub fn of_json(topic: &Value) -> Self {
        Self::deserialize(topic).unwrap_or(Self::Unknown)
    }
}
