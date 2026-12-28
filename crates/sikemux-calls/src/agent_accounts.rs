use crate::agent_updates::Updating;
use serde::{Deserialize, Serialize};
use sikemux_view::agent_accounts::Book;
use sikemux_view::agent_accounts::Profile;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub provider: String,
    pub config_path: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Forget {
    pub provider: Option<String>,
    pub config_path: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAccountsParams {
    pub agent_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveChatParams {
    pub agent_id: String,
    pub account_id: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChatAccounts {
    pub account: Option<NamedAccount>,
    pub others: Vec<NamedAccount>,
    pub none_because: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct NamedAccount {
    pub id: String,
    pub label: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Authenticate {
    pub agent_id: String,
    pub method_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct Removing {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct Choosing {
    pub provider: String,
    pub id: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MovedChat {
    pub agent_id: String,
    pub from: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StayedChat {
    pub agent_id: String,
    pub why: String,
}

#[derive(Serialize, Deserialize)]
pub struct Picked {
    pub book: Book,
    pub undo: Unpicking,
    #[serde(default)]
    pub stayed: Vec<StayedChat>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unpicking {
    pub provider: String,
    pub picked: String,
    pub back_to: String,
    pub moved: Vec<MovedChat>,
}

#[derive(Serialize, Deserialize)]
pub struct Smart {
    pub on: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InProject {
    pub account_id: String,
    pub project: String,
    pub allowed: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Saving {
    pub profile: Profile,
}

#[derive(Serialize, Deserialize)]
pub struct Adding {
    pub provider: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub struct UsingReset {
    pub launcher: String,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct UsedReset {
    pub outcome: sikemux_view::agent_accounts::ResetOutcome,
    pub left: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountUsage {
    pub launcher: String,
    pub provider: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Who the agent says it is signed in as; never an email.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub signed_in: bool,
    pub usage: Option<sikemux_view::agent_accounts::Usage>,
    pub read_at: Option<u64>,
    pub problem: Option<String>,
    #[serde(default)]
    pub next: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<KeptReset>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeptReset {
    pub window: String,
    pub refills: u64,
}

pub const READING_STALE_AFTER_MS: u64 = 15 * 60 * 1000;

impl AccountUsage {
    pub fn is_stale(&self, now_ms: u64) -> bool {
        self.problem.is_some()
            || self
                .read_at
                .is_some_and(|read| now_ms.saturating_sub(read) >= READING_STALE_AFTER_MS)
    }

    /// The most used of the windows over `model`, in percent. A window that has started over
    /// since a stale reading says nothing.
    pub fn used_for(&self, model: Option<&str>, now_ms: u64) -> Option<f64> {
        let usage = self.usage.as_ref()?;
        let mut windows = usage.governing(model);
        if windows.is_empty() {
            windows = usage.deciding().collect();
        }
        let stale = self.is_stale(now_ms);
        (windows.into_iter())
            .filter(|window| !(stale && window.is_past_reset(now_ms)))
            .map(|window| window.used_at(now_ms))
            .reduce(f64::max)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub command: String,
    pub available: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub profile_id: Option<String>,
    pub config_path: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub status: sikemux_view::agent_accounts::CliStatus,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub running: Vec<String>,
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default)]
    pub updating: Option<Updating>,
    #[serde(default)]
    pub unlocks: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub login_env: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Availability {
    pub program: Option<PathBuf>,
    pub failures: Vec<String>,
    pub status: sikemux_view::agent_accounts::CliStatus,
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::agent_accounts::{Usage, UsageWindow};

    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn account(provider: &str, windows: &[(Option<&str>, &str, f64)]) -> AccountUsage {
        let windows = (windows.iter())
            .map(|(scope, span, used)| UsageWindow::new(*scope, span, *used, None, None))
            .collect();
        AccountUsage {
            launcher: "l".into(),
            provider: provider.into(),
            label: String::new(),
            email: None,
            name: None,
            signed_in: true,
            usage: Some(Usage {
                provider: provider.into(),
                plan: None,
                tier: None,
                windows,
                unavailable_reason: None,
                resets: None,
                light: false,
            }),
            read_at: Some(DAY_MS),
            problem: None,
            next: false,
            kept: Vec::new(),
        }
    }

    #[test]
    fn a_gemini_chat_is_not_full_because_claude_and_gpt_are() {
        let account = account(
            "antigravity",
            &[
                (None, "5h", 18.),
                (None, "7d", 51.),
                (Some("Claude and GPT"), "5h", 100.),
                (Some("Claude and GPT"), "7d", 80.),
            ],
        );
        for (model, used) in [
            (Some("gemini-4-neon"), 51.),
            (None, 51.),
            (Some("claude-opus-5-5"), 100.),
        ] {
            assert_eq!(account.used_for(model, DAY_MS), Some(used), "{model:?}");
        }
    }

    #[test]
    fn a_claude_chat_counts_its_own_models_week() {
        let account = account("claude", &[(None, "7d", 40.), (Some("Fable"), "7d", 90.)]);
        assert_eq!(
            account.used_for(Some("claude-fable-5-2"), DAY_MS),
            Some(90.)
        );
        assert_eq!(account.used_for(Some("claude-opus-5-5"), DAY_MS), Some(40.));
    }
}
