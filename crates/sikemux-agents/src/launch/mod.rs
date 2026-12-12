//! How Sikemux starts an agent: its program, arguments, environment and
//! account folder. Every launch, in a terminal or a chat, by the app or by the
//! core, is built here.

pub mod claude_model;
pub mod claude_windows;
pub mod discovery;
pub mod homes;
pub mod model_feed;
pub mod providers;
pub mod skills;
pub mod terminal;
pub mod tools;
pub mod wsl;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sikemux_process::paths::account_dir;
use sikemux_process::user_environment::shell_var;

use crate::sessions::roots::environment_path;

pub use sikemux_wire::protocol::PermissionMode;

/// One agent, as the person set it up: which program, which account and which
/// of their shell's variables it gets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    /// The account folder, or a config file in it; the agent's default when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment_keys: Vec<String>,
}

/// What a launch runs, on top of the launching process's own environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub account_dir: Option<PathBuf>,
}

impl AgentSpec {
    pub fn new(provider: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            ..Self::default()
        }
    }

    pub async fn program(&self) -> Result<PathBuf, String> {
        discovery::resolve(&self.provider, self.executable_path.as_deref()).await
    }

    /// `program` run as this agent: the variables its profile names, with the
    /// values the person's shell gives them, its account folder, the hosted
    /// model providers' keys in `providers`, and the person's PATH, which
    /// holds the system folders Claude reads its sign-in with.
    pub fn launch(&self, program: PathBuf, providers: BTreeMap<String, String>) -> AgentLaunch {
        let mut env = forwarded_environment(&self.environment_keys);
        let account = account_environment(&self.provider, self.config_path.as_deref());
        let account_dir = account.as_ref().map(|(_, dir)| PathBuf::from(dir));
        env.extend(account);
        if let Some(path) = sikemux_process::user_environment::var("PATH") {
            env.insert("PATH".into(), path);
        }
        env.extend(crate::custom_agents::env_for(&self.provider));
        if self.provider == "antigravity" {
            if let Some((name, value)) =
                crate::agent_accounts::antigravity::file_store(self.config_path.as_deref())
            {
                env.insert(name.into(), value.into());
            }
        }
        env.extend(providers);
        AgentLaunch {
            program,
            args: Vec::new(),
            env,
            account_dir,
        }
    }

    /// Like [`AgentSpec::launch`], for a chat: the agent in its ACP mode, on
    /// the provider `providers` wires it to, given the skills library in
    /// `skills`, a data folder [`skills::ready`] made.
    pub fn chat(
        &self,
        program: PathBuf,
        providers: providers::Wiring,
        skills: Option<&Path>,
    ) -> AgentLaunch {
        let mut launch = self.launch(program, providers.env);
        launch.args = crate::acp::native::arguments(&self.provider)
            .unwrap_or_default()
            .iter()
            .map(|argument| (*argument).to_owned())
            .chain(providers.args)
            .collect();
        if let Some(data_dir) = skills {
            skills::chat(data_dir, &self.provider, &mut launch.args, &mut launch.env);
        }
        launch
    }
}

/// The variable naming the folder an agent that keeps accounts keeps each
/// one's sign-in and sessions in.
pub fn account_variable(provider: &str) -> Option<&'static str> {
    let agent = crate::agent_catalog::agent(provider).filter(|agent| agent.accounts)?;
    agent.home.as_ref().map(|home| home.variable)
}

/// The account folder `env`, a launch's environment, names for `provider`.
pub fn named_account<'a>(provider: &str, env: &'a BTreeMap<String, String>) -> Option<&'a str> {
    env.get(account_variable(provider)?).map(String::as_str)
}

/// The variable naming the account folder an agent keeps its sign-in and
/// sessions in: the one `config_path` names, or the one the person's shell
/// points it at.
pub fn account_environment(provider: &str, config_path: Option<&str>) -> Option<(String, String)> {
    let variable = account_variable(provider)?;
    let directory = match config_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => account_dir(path).to_string_lossy().into_owned(),
        None => environment_path(variable)?.to_string_lossy().into_owned(),
    };
    Some((variable.to_owned(), directory))
}

fn forwarded_environment(environment_keys: &[String]) -> BTreeMap<String, String> {
    let mut seen = HashSet::new();
    environment_keys
        .iter()
        .take(64)
        .filter(|key| seen.insert(*key) && valid_environment_key(key))
        .filter_map(|key| Some((key.clone(), from_shell(key)?)))
        .collect()
}

/// `key`'s value in the person's shell, read from 1Password when it is an `op://` reference.
fn from_shell(key: &str) -> Option<String> {
    let value = shell_var(key)?;
    sikemux_keychain::reference::resolve(&value)
        .inspect_err(|error| eprintln!("sikemux core: {key} is left out: {error}"))
        .ok()
}

fn valid_environment_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some('_' | 'A'..='Z' | 'a'..='z'))
        && chars.all(|ch| matches!(ch, '_' | 'A'..='Z' | 'a'..='z' | '0'..='9'))
        && key.len() <= 128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_names_the_agents_account_directory() {
        for (provider, key) in [("codex", "CODEX_HOME"), ("claude", "CLAUDE_CONFIG_DIR")] {
            let mut spec = AgentSpec::new(provider);
            spec.config_path = Some("/profile".into());
            let launch = spec.launch(PathBuf::from("/bin/agent"), BTreeMap::new());
            assert_eq!(launch.env.get(key).map(String::as_str), Some("/profile"));
            assert_eq!(launch.account_dir.as_deref(), Some(Path::new("/profile")));
        }
        assert_eq!(account_environment("opencode", Some("/profile")), None);
    }

    #[test]
    fn only_well_formed_variable_names_are_forwarded() {
        for name in ["PATH", "_private", "a1"] {
            assert!(valid_environment_key(name), "{name}");
        }
        for name in ["", "BAD-KEY", "1A", "A=B", "A B", &"x".repeat(129)] {
            assert!(!valid_environment_key(name), "{name}");
        }
    }

    #[test]
    fn config_files_name_their_directory() {
        assert_eq!(
            account_dir("/home/me/.codex/config.toml"),
            Path::new("/home/me/.codex")
        );
        assert_eq!(
            account_dir("/home/me/.claude"),
            Path::new("/home/me/.claude")
        );
    }
}
