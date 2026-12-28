//! Starting a chat's agent again under the chat: on another account when its
//! own ran out of usage, or after a sign-in, with the prompt that failed sent
//! again once the agent is back.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_fold::UpdateKind;

use crate::agent_accounts::sign_in::{self, SignIn};
use crate::agent_accounts::{allocate, unpaid, usage};
use sikemux_process::clock::epoch_ms;

use super::native::SessionEnd;
use sikemux_wire::protocol::{ChatAccount, ChatContext, ChatLaunch};

use super::super::Core;
use super::Chat;

/// How a connection ended: the chat's session is over, or its agent is to be
/// started again under it.
pub enum Outcome {
    Ended(SessionEnd),
    Rebind(Box<Rebind>),
    /// The agent was let go of, still running, for a core that replaces
    /// this one to take up.
    Released,
}

/// A prompt to send again once the agent is back.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Replay {
    /// Clients have not been shown it yet.
    pub announce: bool,
    pub message_id: Option<String>,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
    /// The person sent it, rather than another agent or Sikemux.
    #[serde(default)]
    pub person: bool,
    /// The fresh session the brief in its context was built for, the only one it goes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_for: Option<String>,
}

impl Replay {
    pub fn whose(&self) -> super::Whose {
        super::Whose::of(self.person)
    }
}

/// Retry state carried across a process rebind (e.g. Antigravity empty-catalog restart
/// while offline), so backoff and the retry window keep advancing instead of looping forever.
#[derive(Clone)]
pub struct NetworkRetryCarry {
    pub started_at: std::time::Instant,
    pub attempts: u32,
}

/// Starts the chat's agent again on the same session.
pub struct Rebind {
    pub launch: ChatLaunch,
    pub replay: Option<Replay>,
    /// Accounts that ran out of usage on the prompt being sent again.
    pub exhausted: Vec<String>,
    /// Set after a sign-in failure, so a second one is shown rather than retried.
    pub signed_in_again: bool,
    /// Set after starting a fresh session to recover from a poisoned vendor trajectory,
    /// so a second failure on the same turn surfaces rather than looping.
    pub poisoned_recovered: bool,
    /// Set after restarting the agent once to re-hydrate an empty/stale model catalog,
    /// so a second failure on the same turn surfaces rather than looping.
    pub catalog_restarted: bool,
    /// Set after restarting the agent once to re-attach missing `sikemux-tools` MCP,
    /// so a second failure on the same turn surfaces rather than looping.
    pub mcp_restarted: bool,
    /// Carried backoff state when a network auto-retry triggers a catalog rebind.
    pub network_retry: Option<NetworkRetryCarry>,
    /// Said in the transcript once the agent is back.
    pub notice: Option<Value>,
}

/// What a connection carries over from the one before it.
pub struct Carried {
    pub replay: Option<Replay>,
    pub exhausted: Vec<String>,
    pub signed_in_again: bool,
    pub poisoned_recovered: bool,
    pub catalog_restarted: bool,
    pub mcp_restarted: bool,
    pub network_retry: Option<NetworkRetryCarry>,
    pub notice: Option<Value>,
    /// A session loaded again under a running chat replays history the chat
    /// already shows.
    pub quiet_load: bool,
}

impl Carried {
    pub fn from(rebind: Option<Box<Rebind>>) -> Self {
        match rebind {
            Some(rebind) => Self {
                replay: rebind.replay,
                exhausted: rebind.exhausted,
                signed_in_again: rebind.signed_in_again,
                poisoned_recovered: rebind.poisoned_recovered,
                catalog_restarted: rebind.catalog_restarted,
                mcp_restarted: rebind.mcp_restarted,
                network_retry: rebind.network_retry,
                notice: rebind.notice,
                quiet_load: true,
            },
            None => Self {
                replay: None,
                exhausted: Vec::new(),
                signed_in_again: false,
                poisoned_recovered: false,
                catalog_restarted: false,
                mcp_restarted: false,
                network_retry: None,
                notice: None,
                quiet_load: false,
            },
        }
    }
}

/// `launch` with `account` in place of the account it names.
pub fn on_account(provider: &str, launch: &ChatLaunch, account: &ChatAccount) -> ChatLaunch {
    let mut moved = launch.clone();
    if let Some(variable) = crate::launch::account_variable(provider) {
        moved.env.remove(variable);
    }
    moved.env.extend(account.env.clone());
    if provider == "antigravity" {
        moved
            .env
            .remove(sikemux_process::vars::ANTIGRAVITY_FILE_STORE);
        let folder = crate::launch::named_account(provider, &moved.env);
        if let Some((name, value)) = crate::agent_accounts::antigravity::file_store(folder) {
            moved.env.insert(name.to_owned(), value.to_owned());
        }
    }
    moved.fallbacks.retain(|fallback| fallback.id != account.id);
    if let Some(previous) = moved.account.replace(account.clone()) {
        if previous.id != account.id {
            moved.fallbacks.push(previous);
        }
    }
    moved
}

/// Names, from the accounts the core keeps, the account `launch` runs on and
/// the person's others it may move to, where the launch does not say.
pub fn name_accounts(core: &Core, launch: &mut ChatLaunch) {
    if !launch.fallbacks.is_empty() {
        return;
    }
    let book = core.workspaces().accounts().unwrap_or_default();
    let folder = crate::launch::named_account(&launch.provider, &launch.env);
    let current = match &launch.account {
        Some(account) => Some(account.id.clone()),
        None => sikemux_agents::agent_accounts::account_in(&book, &launch.provider, folder)
            .map(|profile| profile.id),
    };
    let takers =
        sikemux_agents::agent_accounts::takers(&book, &launch.provider, current.as_deref(), true);
    launch.account = launch.account.take().or(takers.current);
    launch.fallbacks = takers.others;
}

/// Whether the person lets a chat move to another of their accounts with its agent when its
/// own runs out of usage: while smart accounts is on, as it is unless they turned it off.
pub fn switches_at_limit(chat: &Chat) -> bool {
    chat.core.upgrade().is_none_or(|core| {
        let book = core.workspaces().accounts().unwrap_or_default();
        book.auto_switches(chat.provider())
    })
}

fn eligible_fallbacks<'a>(
    book: Option<&sikemux_view::agent_accounts::Book>,
    provider: &str,
    launch: &'a ChatLaunch,
    exhausted: &[String],
    person: bool,
    now: u64,
) -> Vec<&'a ChatAccount> {
    (launch.fallbacks.iter())
        .filter(|fallback| {
            let env = &on_account(provider, launch, fallback).env;
            let named = crate::launch::named_account(provider, env);
            !exhausted.contains(&fallback.id)
                && book.is_none_or(|book| book.allowed_in(&launch.cwd, &fallback.id))
                && sign_in::signed_in(provider, env) != Some(SignIn::SignedOut)
                && !unpaid::is_unpaid(provider, named)
                && !crate::agent_accounts::is_unpaid_free_plan(provider, named, None)
                && (crate::agent_accounts::is_api_key_account(provider, named, None)
                    || !usage::last_reading(provider, named).is_some_and(|reading| {
                        let placing = allocate::Chat {
                            model: launch.model.as_deref(),
                            person,
                        };
                        allocate::full(&reading.usage, placing, now)
                    }))
        })
        .collect()
}

/// The account to move to that is signed in, paid for and not known to be full for the chat:
/// of those, the one next in line, else the first. `person` when the chat answers the person's
/// own message, which may use the last tenth agents leave them.
pub fn next_account<'a>(
    chat: &Chat,
    provider: &str,
    launch: &'a ChatLaunch,
    exhausted: &[String],
    person: bool,
) -> Option<&'a ChatAccount> {
    let book = chat
        .core
        .upgrade()
        .and_then(|core| core.workspaces().accounts());
    let now = epoch_ms();
    let open = eligible_fallbacks(book.as_ref(), provider, launch, exhausted, person, now);
    let placed = chat.core.upgrade().and_then(|core| {
        (core.chat_above().account_with_room)(&core, provider, launch, person, &|profile| {
            open.iter().any(|fallback| fallback.id == profile)
        })
    });
    let best = placed.and_then(|placed| open.iter().find(|fallback| fallback.id == placed));
    best.or(open.first()).copied()
}

pub fn switch_notice(launch: &ChatLaunch, to: &ChatAccount, reason: &str) -> Value {
    let from = launch
        .account
        .as_ref()
        .map(|account| account.label.as_str());
    account_notice(from, to, reason)
}

pub fn account_notice(from: Option<&str>, to: &ChatAccount, reason: &str) -> Value {
    json!({
        "sessionUpdate": UpdateKind::AccountSwitched,
        "account": to.id,
        "label": to.label,
        "from": from,
        "reason": reason,
    })
}

pub fn error_message(message: impl std::fmt::Display) -> Value {
    let text = message.to_string();
    if crate::acp::failure::sounds_offline(&text) {
        return crate::acp::failure::Failure::lost_connection(text).payload(None);
    }
    json!({ "message": text })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use crate::launch::PermissionMode;

    fn antigravity_launch(account: ChatAccount, env: BTreeMap<String, String>) -> ChatLaunch {
        ChatLaunch {
            agent_id: "agent-test".into(),
            provider: "antigravity".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: PathBuf::from("/tmp"),
            env,
            mcp_servers: Vec::new(),
            permission_mode: PermissionMode::Auto,
            resume_id: Some("conv-1".into()),
            model: Some("claude-opus-5-5".into()),
            model_provider: None,
            effort: None,
            account: Some(account),
            fallbacks: Vec::new(),
        }
    }

    #[test]
    fn switching_antigravity_from_added_to_builtin_clears_file_token_store_override() {
        let var = crate::launch::account_variable("antigravity").expect("account env var");
        let file_store = sikemux_process::vars::ANTIGRAVITY_FILE_STORE;

        let added = ChatAccount {
            id: "acct-2".into(),
            label: "Account 2".into(),
            env: BTreeMap::from([(var.to_owned(), "~/.gemini-acct-2".into())]),
        };
        let builtin = ChatAccount {
            id: "builtin-antigravity".into(),
            label: "Antigravity".into(),
            env: BTreeMap::new(),
        };

        let mut env = added.env.clone();
        env.insert(file_store.to_owned(), "1".into());
        let launch = antigravity_launch(added.clone(), env);

        let moved_to_builtin = on_account("antigravity", &launch, &builtin);
        assert!(!moved_to_builtin.env.contains_key(var));
        let expected_builtin = crate::agent_accounts::antigravity::file_store(None).map(|(_, v)| v);
        assert_eq!(
            moved_to_builtin.env.get(file_store).map(String::as_str),
            expected_builtin
        );

        let moved_back_to_added = on_account("antigravity", &moved_to_builtin, &added);
        assert_eq!(
            moved_back_to_added.env.get(var).map(String::as_str),
            Some("~/.gemini-acct-2")
        );
        assert_eq!(
            moved_back_to_added.env.get(file_store).map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn eligible_fallbacks_skips_free_codex_and_keeps_paid_or_api_key_siblings() {
        use crate::agent_accounts::status::{self, AgentStatus};
        use crate::agent_accounts::usage::{Usage, UsageWindow};

        let var = crate::launch::account_variable("codex").expect("codex account env var");
        let free_dir = tempfile::tempdir().expect("free codex dir");
        let pro_dir = tempfile::tempdir().expect("pro codex dir");
        let api_dir = tempfile::tempdir().expect("api codex dir");
        let free_path = free_dir.path().to_str().unwrap().to_owned();
        let pro_path = pro_dir.path().to_str().unwrap().to_owned();
        let api_path = api_dir.path().to_str().unwrap().to_owned();
        std::fs::write(
            free_dir.path().join("auth.json"),
            r#"{"auth_mode":"chatgpt","tokens":{"account_id":"acct-free"}}"#,
        )
        .expect("write free auth.json");
        std::fs::write(
            pro_dir.path().join("auth.json"),
            r#"{"auth_mode":"chatgpt","tokens":{"account_id":"acct-pro"}}"#,
        )
        .expect("write pro auth.json");
        std::fs::write(
            api_dir.path().join("auth.json"),
            r#"{"OPENAI_API_KEY":"sk-test","tokens":null}"#,
        )
        .expect("write api auth.json");

        usage::remember(
            "codex",
            Some(&free_path),
            Usage {
                provider: "codex".into(),
                plan: Some("free".into()),
                tier: Some("Free".into()),
                windows: vec![UsageWindow {
                    label: "30d".into(),
                    scope: None,
                    used_percent: 0.0,
                    resets_at: None,
                    window_minutes: Some(43_200),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        );
        usage::remember(
            "codex",
            Some(&pro_path),
            Usage {
                provider: "codex".into(),
                plan: Some("pro".into()),
                tier: Some("Pro".into()),
                windows: vec![UsageWindow {
                    label: "5h".into(),
                    scope: None,
                    used_percent: 20.0,
                    resets_at: None,
                    window_minutes: Some(300),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        );
        usage::remember(
            "codex",
            Some(&api_path),
            Usage {
                provider: "codex".into(),
                plan: Some("free".into()),
                tier: Some("Free".into()),
                windows: vec![UsageWindow {
                    label: "30d".into(),
                    scope: None,
                    used_percent: 100.0,
                    resets_at: None,
                    window_minutes: Some(43_200),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        );
        status::remember(
            "codex",
            Some(&api_path),
            AgentStatus::Ready {
                account: Some("apiKey".into()),
            },
        );

        let free_acct = ChatAccount {
            id: "codex-free".into(),
            label: "Codex Free".into(),
            env: BTreeMap::from([(var.to_owned(), free_path.clone())]),
        };
        let pro_acct = ChatAccount {
            id: "codex-pro".into(),
            label: "Codex Pro".into(),
            env: BTreeMap::from([(var.to_owned(), pro_path.clone())]),
        };
        let api_acct = ChatAccount {
            id: "codex-api".into(),
            label: "Codex API".into(),
            env: BTreeMap::from([(var.to_owned(), api_path.clone())]),
        };
        let launch = ChatLaunch {
            agent_id: "agent-codex".into(),
            provider: "codex".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: PathBuf::from("/tmp"),
            env: BTreeMap::new(),
            mcp_servers: Vec::new(),
            permission_mode: PermissionMode::Auto,
            resume_id: Some("conv-1".into()),
            model: Some("gpt-6-astra".into()),
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: vec![free_acct, pro_acct, api_acct],
        };

        let open = eligible_fallbacks(None, "codex", &launch, &[], false, epoch_ms());
        let ids: Vec<&str> = open.iter().map(|acct| acct.id.as_str()).collect();
        assert_eq!(ids, vec!["codex-pro", "codex-api"]);

        usage::forget("codex", Some(&free_path));
        usage::forget("codex", Some(&pro_path));
        usage::forget("codex", Some(&api_path));
        status::forget(Some("codex"), Some(&api_path));
    }
}
