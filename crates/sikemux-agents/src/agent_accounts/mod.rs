//! The person's accounts with their agents, which the core keeps so a host
//! with no app still knows them. A profile names an agent, the folder its CLI
//! keeps one sign-in in, and optionally its program and which of the person's
//! variables it gets. Signing in runs the agent's own login; Sikemux never
//! reads or stores a credential.

pub mod allocate;
pub mod antigravity;
mod claude_resets;
pub mod defaults;
pub mod folders;
pub mod last_known;
pub mod plan_limits;
pub mod sign_in;
pub mod status;
pub mod unpaid;
pub mod usage;

use std::collections::BTreeMap;
use std::path::Path;

use sikemux_process::command::{AsyncCommand, Command};
use sikemux_process::user_shell::login_shell_environment;
pub use sikemux_view::agent_accounts::{by_hand, Book, Profile, BUILT_IN};

use crate::launch::{account_environment, AgentSpec};
use sikemux_wire::protocol::ChatAccount;

/// The name the account goes by, with who it was last heard signed in as.
pub fn known_name(profile: &Profile) -> String {
    let known = status::known(&profile.provider, profile.config_path.as_deref());
    let account = known
        .as_ref()
        .and_then(|(checked, _)| checked.account.as_ref());
    profile.shown_name(account.and_then(|account| account.as_ref().ok()))
}

pub fn profile_spec(profile: &Profile) -> AgentSpec {
    AgentSpec {
        provider: profile.provider.clone(),
        executable_path: profile.executable_path.clone(),
        config_path: profile.config_path.clone(),
        environment_keys: profile.environment_keys.clone(),
    }
}

pub fn book_spec(book: &Book, provider: &str, config_path: Option<&str>) -> AgentSpec {
    book.profiles
        .iter()
        .find(|profile| {
            profile.provider == provider && profile.config_path.as_deref() == config_path
        })
        .map(profile_spec)
        .unwrap_or_else(|| AgentSpec {
            config_path: config_path.map(str::to_owned),
            ..AgentSpec::new(provider)
        })
}

/// The account of `provider` whose folder is `folder`, built-in ones included.
pub fn account_in(book: &Book, provider: &str, folder: Option<&str>) -> Option<Profile> {
    book.clone()
        .with_built_ins()
        .profiles
        .into_iter()
        .filter(|profile| profile.provider == provider)
        .find(|profile| {
            account_environment(provider, profile.config_path.as_deref())
                .map(|(_, dir)| dir)
                .as_deref()
                == folder
        })
}

/// Whether `profile` is signed in as `provider`: respects a remembered sign-out, otherwise
/// reads its account file and falls back to the last status check (or cached usage reading when
/// status is still unknown) if the file cannot be read.
pub fn profile_signed_in(provider: &str, profile: &Profile) -> bool {
    let cached = status::cached(provider, profile.config_path.as_deref());
    if matches!(cached, Some(status::AgentStatus::SignedOut { .. })) {
        return false;
    }
    let env = account_environment(provider, profile.config_path.as_deref())
        .into_iter()
        .collect();
    match sign_in::signed_in(provider, &env) {
        Some(sign_in::SignIn::Account(_)) => true,
        Some(sign_in::SignIn::SignedOut) => false,
        None => match cached {
            Some(status::AgentStatus::Ready { .. }) => true,
            None | Some(status::AgentStatus::Unknown) => {
                usage::last_reading(provider, profile.config_path.as_deref()).is_some()
            }
            Some(
                status::AgentStatus::Missing
                | status::AgentStatus::Broken { .. }
                | status::AgentStatus::SignedOut { .. },
            ) => false,
        },
    }
}

/// Whether an account is authenticated via direct API key (rather than a subscription plan).
pub fn is_api_key_account(
    provider: &str,
    config_path: Option<&str>,
    launcher_status: Option<&status::AgentStatus>,
) -> bool {
    if matches!(
        launcher_status,
        Some(status::AgentStatus::Ready { account })
            if sikemux_view::agent_accounts::is_api_key_auth(account.as_deref())
    ) {
        return true;
    }
    let Some((checked, _)) = status::known(provider, config_path) else {
        return false;
    };
    if matches!(
        &checked.status,
        status::AgentStatus::Ready { account }
            if sikemux_view::agent_accounts::is_api_key_auth(account.as_deref())
    ) {
        return true;
    }
    checked
        .account
        .as_ref()
        .and_then(|res| res.as_ref().ok())
        .is_some_and(|account| {
            sikemux_view::agent_accounts::is_api_key_auth(account.method.as_deref())
        })
}

/// Whether an account is signed into an unpaid Free tier (no paid subscription and no API key),
/// such as a ChatGPT Free account on Codex.
pub fn is_unpaid_free_plan(
    provider: &str,
    config_path: Option<&str>,
    launcher_status: Option<&status::AgentStatus>,
) -> bool {
    if !matches!(provider, "codex" | "claude") {
        return false;
    }
    if is_api_key_account(provider, config_path, launcher_status) {
        return false;
    }
    if let Some(reading) = usage::last_reading(provider, config_path) {
        let plan = reading
            .usage
            .plan
            .as_deref()
            .map(str::trim)
            .filter(|plan| !plan.is_empty())
            .or_else(|| {
                reading
                    .usage
                    .tier
                    .as_deref()
                    .map(str::trim)
                    .filter(|tier| !tier.is_empty())
            });
        if plan.is_some() {
            return sikemux_view::agent_accounts::is_unpaid_free_plan_tier(provider, plan);
        }
    }
    status::known(provider, config_path)
        .and_then(|(checked, _)| checked.account.and_then(Result::ok))
        .is_some_and(|account| account.is_unpaid_free_plan(provider))
}

/// Whether `id` is still a usable account of `provider` in `cwd`.
pub fn can_keep(book: &Book, provider: &str, id: &str, cwd: &Path) -> bool {
    let book = book.clone().with_built_ins();
    let Some(profile) = book
        .profile(id)
        .filter(|profile| profile.provider == provider)
    else {
        return false;
    };
    if unpaid::is_unpaid(provider, profile.config_path.as_deref())
        || is_unpaid_free_plan(provider, profile.config_path.as_deref(), None)
        || !book.allowed_in(cwd, &profile.id)
    {
        return false;
    }
    let cached = status::cached(provider, profile.config_path.as_deref());
    if matches!(cached, Some(status::AgentStatus::SignedOut { .. })) {
        return false;
    }
    if matches!(cached, Some(status::AgentStatus::Ready { .. })) {
        return true;
    }
    let env = account_environment(provider, profile.config_path.as_deref())
        .into_iter()
        .collect();
    match sign_in::signed_in(provider, &env) {
        Some(sign_in::SignIn::SignedOut) => {
            // Only drop on a missing account file when another account is confirmed signed in,
            // so test stand-ins that omit `.claude.json` still keep their only account.
            !book
                .profiles
                .iter()
                .any(|other| other.provider == provider && profile_signed_in(provider, other))
        }
        _ => true,
    }
}

/// The accounts a chat of `provider` on the account `current` may carry on in: those signed
/// in, and once it has started, only those that keep its chats where `current` does.
pub fn takers(book: &Book, provider: &str, current: Option<&str>, started: bool) -> Takers {
    let book = book.clone().with_built_ins();
    let own: Vec<&Profile> = (book.profiles.iter())
        .filter(|profile| profile.provider == provider)
        .collect();
    let current = own
        .iter()
        .find(|profile| Some(profile.id.as_str()) == current);
    let named = |profile: &Profile| chat_account(profile);
    let others: Vec<&&Profile> = (own.iter())
        .filter(|other| current.is_none_or(|current| current.id != other.id))
        .collect();
    let signed_in: Vec<&&Profile> = (others.iter().copied())
        .filter(|other| profile_signed_in(provider, other))
        .collect();
    let paid: Vec<&&Profile> = (signed_in.iter().copied())
        .filter(|other| {
            !unpaid::is_unpaid(provider, other.config_path.as_deref())
                && !is_unpaid_free_plan(provider, other.config_path.as_deref(), None)
        })
        .collect();
    let from = current.and_then(|current| current.config_path.as_deref());
    let taking: Vec<ChatAccount> = (paid.iter())
        .filter(|other| {
            !started || folders::shares_chats(provider, from, other.config_path.as_deref())
        })
        .map(|other| named(other))
        .collect();
    let agent = crate::agent_catalog::agent(provider).map_or(provider, |agent| agent.label);
    let none_because = taking.is_empty().then(|| match () {
        _ if others.is_empty() => format!("{agent} has no other account here"),
        _ if signed_in.is_empty() => format!("No other {agent} account is signed in"),
        _ if paid.is_empty() => {
            let all_unpaid = signed_in.iter().all(|other| {
                matches!(
                    unpaid::reason(provider, other.config_path.as_deref()).as_deref(),
                    Some(
                        sikemux_view::agent_accounts::SUBSCRIPTION_PAST_DUE
                            | sikemux_view::agent_accounts::SUBSCRIPTION_EXPIRED
                    ) | None
                )
            });
            if all_unpaid {
                format!("The other {agent} accounts' plans are unpaid")
            } else {
                format!("The other {agent} accounts are currently unavailable")
            }
        }
        _ => format!("The other {agent} accounts keep their chats apart from this one"),
    });
    Takers {
        current: current.map(|current| named(current)),
        others: taking,
        none_because,
    }
}

/// The account a chat runs on, the others it may carry on in, and why there are none when
/// there are none.
pub struct Takers {
    pub current: Option<ChatAccount>,
    pub others: Vec<ChatAccount>,
    pub none_because: Option<String>,
}

/// The account as a chat names it.
pub fn chat_account(profile: &Profile) -> ChatAccount {
    ChatAccount {
        id: profile.id.clone(),
        label: known_name(profile),
        env: account_environment(&profile.provider, profile.config_path.as_deref())
            .into_iter()
            .collect(),
    }
}

/// One account, the same whether its folder is written as the person set it (`~/.claude-work`)
/// or as a chat's launch spells it out.
fn key(provider: &str, config_path: Option<&str>) -> String {
    let folder = config_path
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| {
            sikemux_process::paths::account_dir(path)
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default();
    format!("{provider}\0{folder}")
}

/// `program` run as `provider` on the account in `config_path`, with the
/// person's shell variables, for a one-off question to its CLI.
pub fn cli(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> AsyncCommand {
    let spec = AgentSpec {
        config_path: config_path.map(str::to_owned),
        ..AgentSpec::new(provider)
    };
    let mut command =
        Command::into_async(sikemux_process::user_environment::agent_command(program));
    command
        .envs(login_shell_environment())
        .envs(spec.launch(program.to_path_buf(), providers).env)
        .kill_on_drop(true);
    if provider == "antigravity" {
        command.envs(antigravity::file_store(config_path));
    }
    command
}

/// What an agent that keeps no accounts of its own answers when asked for one.
pub const NO_ACCOUNTS: &str = "Only Claude, Codex and Antigravity keep separate accounts";

/// The core's calls about accounts and their limits, all of them the app's own.
pub const METHODS: [&str; 18] = [
    "agentAccounts",
    "setAgentAccounts",
    "saveAgentAccount",
    "removeAgentAccount",
    "selectAgentAccount",
    "setSmartAccounts",
    "unpinAgentAccount",
    "setAccountInProject",
    "addAgentAccount",
    "agentStatus",
    "agentAccountStatus",
    "agentUsage",
    "forgetAgentStatus",
    "markAgentSignedOut",
    "cancelResume",
    "retryFailed",
    "discardFailed",
    "authenticateChat",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_moved_to_another_agent_is_no_longer_that_agents_choice() {
        let local = |provider: &str| Profile {
            id: "local".into(),
            name: "Local".into(),
            provider: provider.into(),
            accent: "#abcdef".into(),
            executable_path: None,
            config_path: None,
            environment_keys: Vec::new(),
        };
        let mut book = Book {
            profiles: vec![local("claude")],
            selected: BTreeMap::from([("claude".to_owned(), "local".to_owned())]),
            ..Book::default()
        };
        book.save(local("codex"));
        assert!(!book.selected.contains_key("claude"));
        assert_eq!(book.profiles.len(), 1);
        assert_eq!(
            book.profile("local")
                .map(|profile| profile.provider.as_str()),
            Some("codex")
        );
    }

    /// Settings › Agents said Claude was signed out while Models showed the account in use signed
    /// in: with the built-in account in use, Agents read the first added account instead.
    #[test]
    fn the_built_in_account_is_in_use_until_another_is_chosen() {
        let work = Profile {
            id: "work".into(),
            name: "Work".into(),
            provider: "claude".into(),
            accent: "#abcdef".into(),
            executable_path: None,
            config_path: Some("/accounts/work".into()),
            environment_keys: Vec::new(),
        };
        let mut book = Book {
            profiles: vec![work],
            ..Book::default()
        }
        .with_built_ins();
        let in_use = |book: &Book| book.in_use("claude").map(|profile| profile.id.clone());
        assert_eq!(in_use(&book).as_deref(), Some("builtin-claude"));
        book.selected.insert("claude".into(), "work".into());
        assert_eq!(in_use(&book).as_deref(), Some("work"));
        book.selected.insert("claude".into(), "removed".into());
        assert_eq!(in_use(&book).as_deref(), Some("builtin-claude"));
    }

    #[test]
    fn takers_keeps_signed_in_account_when_config_is_mid_write() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(a.join("projects")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        crate::os::symlink(&a.join("projects"), &b.join("projects")).unwrap();
        std::fs::write(
            a.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"a-uuid"}}"#,
        )
        .unwrap();
        std::fs::write(b.join(".claude.json"), r#"{"oauthAcc"#).unwrap();
        let a_path = a.to_string_lossy().into_owned();
        let b_path = b.to_string_lossy().into_owned();
        status::remember(
            "claude",
            Some(&b_path),
            status::AgentStatus::Ready {
                account: Some("subscription".into()),
            },
        );
        let book = Book {
            profiles: vec![
                Profile {
                    id: "kishore-pers".into(),
                    name: "Kishore Pers".into(),
                    provider: "claude".into(),
                    accent: "#d97757".into(),
                    executable_path: None,
                    config_path: Some(a_path),
                    environment_keys: Vec::new(),
                },
                Profile {
                    id: "kishore".into(),
                    name: "Kishore".into(),
                    provider: "claude".into(),
                    accent: "#e0a030".into(),
                    executable_path: None,
                    config_path: Some(b_path),
                    environment_keys: Vec::new(),
                },
            ],
            ..Book::default()
        };
        let takers = takers(&book, "claude", Some("kishore-pers"), true);
        assert!(
            takers.others.iter().any(|other| other.id == "kishore"),
            "half-written .claude.json must not drop a signed-in account from takers"
        );
    }

    #[test]
    fn takers_drops_account_marked_signed_out_even_with_account_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(a.join("projects")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        crate::os::symlink(&a.join("projects"), &b.join("projects")).unwrap();
        std::fs::write(
            a.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"a-uuid"}}"#,
        )
        .unwrap();
        std::fs::write(
            b.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"b-uuid"}}"#,
        )
        .unwrap();
        let a_path = a.to_string_lossy().into_owned();
        let b_path = b.to_string_lossy().into_owned();
        status::remember("claude", Some(&b_path), status::AgentStatus::signed_out());
        let book = Book {
            profiles: vec![
                Profile {
                    id: "vikas".into(),
                    name: "Vikas".into(),
                    provider: "claude".into(),
                    accent: "#d97757".into(),
                    executable_path: None,
                    config_path: Some(a_path),
                    environment_keys: Vec::new(),
                },
                Profile {
                    id: "ankit".into(),
                    name: "Ankit".into(),
                    provider: "claude".into(),
                    accent: "#e0a030".into(),
                    executable_path: None,
                    config_path: Some(b_path),
                    environment_keys: Vec::new(),
                },
            ],
            ..Book::default()
        };
        let takers = takers(&book, "claude", Some("vikas"), true);
        assert!(
            !takers.others.iter().any(|other| other.id == "ankit"),
            "an account remembered as SignedOut must not be offered as a taker"
        );
    }

    #[test]
    fn profile_signed_in_keeps_builtin_antigravity_with_usage_reading_while_status_unknown() {
        let builtin = Profile {
            id: "builtin-antigravity".into(),
            name: "Antigravity".into(),
            provider: "antigravity".into(),
            accent: "#4285f4".into(),
            executable_path: None,
            config_path: None,
            environment_keys: Vec::new(),
        };
        status::forget(Some("antigravity"), None);
        usage::forget("antigravity", None);
        assert!(!profile_signed_in("antigravity", &builtin));

        usage::note_live(
            "antigravity",
            None,
            vec![usage::UsageWindow {
                label: "Claude and GPT · 5h".into(),
                scope: Some("Claude and GPT".into()),
                used_percent: 11.0,
                resets_at: None,
                window_minutes: Some(300),
            }],
        );
        assert!(
            profile_signed_in("antigravity", &builtin),
            "built-in Antigravity with a cached usage reading must count as signed in before status resolves"
        );

        status::remember("antigravity", None, status::AgentStatus::Unknown);
        assert!(
            profile_signed_in("antigravity", &builtin),
            "built-in Antigravity with Unknown status and a cached usage reading must remain signed in"
        );

        status::remember("antigravity", None, status::AgentStatus::signed_out());
        assert!(!profile_signed_in("antigravity", &builtin));

        status::forget(Some("antigravity"), None);
        usage::forget("antigravity", None);
    }
}
