//! Whether each agent can be used right now: found, working, and signed in,
//! and who an account is signed in as. Every agent answers sign-in its own
//! way through its own CLI, and some cannot answer at all, so `Unknown` is an
//! honest answer rather than a failure. Sikemux never reads a credential.

use sikemux_process::command::{AsyncCommand, Stdio};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::sync::Locked;

use super::antigravity;
use super::folders::{claude_config_file, link_shared, sessions_root};
use super::usage::codex_app_server;
use super::{cli, key};
use crate::agent_catalog::{self, AgentKind};
use crate::launch::{discovery, AgentSpec};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AgentStatus {
    /// No binary was found.
    Missing,
    /// A binary was found but does not run.
    Broken { reason: String },
    /// Installed, with no usable credentials.
    SignedOut,
    /// Installed and signed in. `account` is the kind of sign-in when the CLI says, never who.
    #[serde(rename_all = "camelCase")]
    Ready { account: Option<String> },
    /// The agent has no reliable way to say whether it is signed in.
    Unknown,
}

/// How a refusal for a signed-out agent ends.
pub const NEEDS_SIGN_IN: &str = " and needs signing in first";

impl AgentStatus {
    /// What a device is told: `ready`, `signedOut` and so on.
    pub fn state(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Broken { .. } => "broken",
            Self::SignedOut => "signedOut",
            Self::Ready { .. } => "ready",
            Self::Unknown => "unknown",
        }
    }

    /// Why an agent labelled `label` cannot be started now, if it cannot.
    pub fn refusal(&self, label: &str) -> Option<String> {
        match self {
            Self::Missing => Some(format!("{label} is not installed on this host")),
            Self::SignedOut => Some(format!("{label} is signed out on this host{NEEDS_SIGN_IN}")),
            Self::Broken { .. } => Some(format!("{label} does not start on this host")),
            Self::Ready { .. } | Self::Unknown => None,
        }
    }
}

/// Who one account is signed in as, in its agent's own words.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub signed_in: bool,
    /// The person's own name on the account, where the agent keeps one.
    pub name: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub organization: Option<String>,
    /// `subscription`, `apiKey`, or what else the CLI says it signs in with.
    pub method: Option<String>,
    /// Where the account keeps its chats: accounts that share it can take over each other's chats.
    pub sessions: Option<String>,
}

/// Long enough for a CLI that starts slowly; a check that takes longer answers `Unknown`.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const STATUS_CONCURRENCY: usize = 4;
const MAX_KEPT: usize = 64;

async fn status_turn() -> Option<SemaphorePermit<'static>> {
    static TURNS: Semaphore = Semaphore::const_new(STATUS_CONCURRENCY);
    TURNS.acquire().await.ok()
}

/// What one look at an account found: whether it is signed in and, for
/// Claude and Codex, who as.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    pub status: AgentStatus,
    pub account: Option<Result<AccountStatus, String>>,
}

/// An account's last answer, and whether it still holds or is only shown
/// while the account is asked again.
struct Kept {
    checked: Checked,
    holds: bool,
}

fn kept() -> &'static Mutex<HashMap<String, Kept>> {
    static KEPT: OnceLock<Mutex<HashMap<String, Kept>>> = OnceLock::new();
    KEPT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Moves on each time answers are forgotten, so an answer asked for before
/// is not kept after.
static FORGOTTEN: AtomicU64 = AtomicU64::new(0);

pub fn generation() -> u64 {
    FORGOTTEN.load(Ordering::SeqCst)
}

/// The last answer for one account, and whether it still holds.
pub fn known(provider: &str, config_path: Option<&str>) -> Option<(Checked, bool)> {
    let kept = kept().locked();
    let kept = kept.get(&key(provider, config_path))?;
    Some((kept.checked.clone(), kept.holds))
}

/// The last sign-in heard for one account.
pub fn cached(provider: &str, config_path: Option<&str>) -> Option<AgentStatus> {
    known(provider, config_path).map(|(checked, _)| checked.status)
}

/// Keeps what an account answered unless its answers were forgotten since
/// `generation`, and says whether it differs from the last answer.
pub fn keep(provider: &str, config_path: Option<&str>, checked: &Checked, generation: u64) -> bool {
    let mut kept = kept().locked();
    if self::generation() != generation {
        return false;
    }
    if kept.len() >= MAX_KEPT {
        kept.clear();
    }
    let previous = kept.insert(
        key(provider, config_path),
        Kept {
            checked: checked.clone(),
            holds: true,
        },
    );
    previous.is_none_or(|previous| previous.checked != *checked)
}

/// Holds one account at `status`, whatever its CLI last said.
pub fn remember(provider: &str, config_path: Option<&str>, status: AgentStatus) {
    let mut kept = kept().locked();
    let kept = kept
        .entry(key(provider, config_path))
        .or_insert_with(|| Kept {
            checked: Checked {
                status: status.clone(),
                account: None,
            },
            holds: true,
        });
    kept.checked.status = status;
    kept.holds = true;
}

/// Forgets one account's answer, so the next look waits for a new one. With
/// no provider, every answer is still shown but only until it is asked again.
pub fn forget(provider: Option<&str>, config_path: Option<&str>) {
    let mut kept = kept().locked();
    FORGOTTEN.fetch_add(1, Ordering::SeqCst);
    match provider {
        Some(provider) => {
            kept.remove(&key(provider, config_path));
        }
        None => kept.values_mut().for_each(|kept| kept.holds = false),
    }
}

/// Asks the account's own CLI whether it is signed in, and for Claude and
/// Codex who as, waiting for a turn among the other programs being asked.
pub async fn ask(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> Checked {
    let _turn = status_turn().await;
    if agent_catalog::agent(provider).is_some_and(|agent| agent.accounts) {
        let account = account(provider, program, config_path, providers).await;
        return Checked {
            status: sign_in_of(&account),
            account: Some(account),
        };
    }
    Checked {
        status: check_sign_in(provider, program, config_path, providers).await,
        account: None,
    }
}

fn sign_in_of(account: &Result<AccountStatus, String>) -> AgentStatus {
    match account {
        Ok(account) if account.signed_in => AgentStatus::Ready {
            account: account.method.clone(),
        },
        Ok(_) => AgentStatus::SignedOut,
        Err(reason) if reason.starts_with(super::usage::CONFIG_BROKEN) => AgentStatus::Broken {
            reason: reason.clone(),
        },
        Err(_) => AgentStatus::Unknown,
    }
}

/// Where `spec`'s program is, and why each program tried before it failed.
pub async fn locate(spec: &AgentSpec) -> (Option<PathBuf>, Vec<String>) {
    let Some(def) = agent_catalog::agent(&spec.provider) else {
        return (None, Vec::new());
    };
    let candidates = discovery::candidates(def, spec.executable_path.as_deref());
    discovery::first_healthy(def, candidates).await
}

/// An agent with no working program: missing, or broken by what `failures` say.
pub fn unfound(failures: &[String]) -> AgentStatus {
    if failures.is_empty() {
        AgentStatus::Missing
    } else {
        AgentStatus::Broken {
            reason: failures.join("; "),
        }
    }
}

/// Where `spec`'s program is, or why there is none: it is missing or broken.
pub async fn find(spec: &AgentSpec) -> Result<PathBuf, AgentStatus> {
    match locate(spec).await {
        (Some(program), _) => Ok(program),
        (None, failures) => Err(unfound(&failures)),
    }
}

/// Provider keys OpenCode reads from the environment; any one of them is a way in.
const OPENCODE_KEY_VARIABLES: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_GENERATIVE_AI_API_KEY",
    "GROQ_API_KEY",
    "XAI_API_KEY",
    "MISTRAL_API_KEY",
    "DEEPSEEK_API_KEY",
];

/// `pi auth check` answers with its exit code: 0 ready, 1 not ready, 2 credentials that no longer work.
/// Anything else means this pi does not know the command.
fn pi_status(exit_code: Option<i32>) -> AgentStatus {
    match exit_code {
        Some(0) => AgentStatus::Ready { account: None },
        Some(1 | 2) => AgentStatus::SignedOut,
        _ => AgentStatus::Unknown,
    }
}

/// The `account` of an agent that is ready only on its free models, with no sign-in or key.
pub const FREE_MODELS: &str = "freeModels";

/// How many credentials OpenCode keeps, if its database can be read. A provider key in the
/// environment counts as well, since OpenCode reads those without a stored credential. With
/// neither, OpenCode still runs its own free models, unless they are turned off.
fn opencode_status<'a>(
    stored: Option<usize>,
    environment: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> AgentStatus {
    if stored.is_some_and(|count| count > 0) {
        return AgentStatus::Ready { account: None };
    }
    let set: Vec<(&str, &str)> = environment
        .into_iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .collect();
    if set
        .iter()
        .any(|(name, _)| OPENCODE_KEY_VARIABLES.contains(name))
    {
        return AgentStatus::Ready {
            account: Some("apiKey".into()),
        };
    }
    let free_models_off = set.iter().any(|(name, value)| {
        *name == "OPENCODE_DISABLE_FREE_MODELS" && !matches!(value.trim(), "0" | "false")
    });
    match stored {
        Some(_) if free_models_off => AgentStatus::SignedOut,
        Some(_) => AgentStatus::Ready {
            account: Some(FREE_MODELS.into()),
        },
        None => AgentStatus::Unknown,
    }
}

async fn exit_code_and_output(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
    args: &[&str],
) -> Option<(Option<i32>, String)> {
    answered(cli(provider, program, config_path, BTreeMap::new()), args).await
}

async fn answered(mut command: AsyncCommand, args: &[&str]) -> Option<(Option<i32>, String)> {
    command
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(CHECK_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    Some((output.status.code(), said))
}

/// Whether what a CLI printed says it has no sign-in, as opposed to failing for another reason
/// such as having no network.
fn says_signed_out(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "sign in",
        "sign-in",
        "signed in",
        "log in",
        "login",
        "logged in",
        "authenticat",
    ]
    .iter()
    .any(|phrase| said.contains(phrase))
}

/// Asks the agent's own CLI whether it is signed in, with the profile's environment so it answers
/// for the right account. A check that fails or times out says `Unknown` rather than signed out.
async fn check_sign_in(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> AgentStatus {
    match AgentKind::from_name(provider) {
        Some(kind) => {
            kind.ops()
                .sign_in_status(program, config_path, providers)
                .await
        }
        None => AgentStatus::Unknown,
    }
}

pub async fn account_sign_in(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
) -> AgentStatus {
    sign_in_of(&account(provider, program, config_path, BTreeMap::new()).await)
}

pub(crate) async fn pi_sign_in(program: &Path, config_path: Option<&str>) -> AgentStatus {
    match exit_code_and_output("pi", program, config_path, &["auth", "check", "--json"]).await {
        Some((code, _)) => pi_status(code),
        None => AgentStatus::Unknown,
    }
}

/// `agy models` answers only when agy is signed in with Google, and a failure that does not
/// say so, such as no network, is `Unknown`; a Gemini key Sikemux
/// passes in `providers` stands in for it otherwise. An added account answers only by its own
/// sign-in.
pub(crate) async fn antigravity_sign_in(
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> AgentStatus {
    let account = match antigravity::added(config_path) {
        Ok(account) => account,
        Err(reason) => return AgentStatus::Broken { reason },
    };
    let mut command = cli("antigravity", program, config_path, BTreeMap::new());
    if let Some(account) = account {
        if !account.signed_in() {
            return AgentStatus::SignedOut;
        }
        let Ok(question) = account.question(&mut command) else {
            return AgentStatus::Unknown;
        };
        return match answered(command, &["models"]).await {
            Some(_) if !question.on_file_store() => AgentStatus::Unknown,
            Some((Some(0), _)) => AgentStatus::Ready {
                account: Some("subscription".into()),
            },
            Some((_, said)) if says_signed_out(&said) => AgentStatus::SignedOut,
            Some(_) | None => AgentStatus::Unknown,
        };
    }
    let keyed = providers
        .get("GEMINI_API_KEY")
        .is_some_and(|key| !key.trim().is_empty());
    match answered(command, &["models"]).await {
        Some((Some(0), _)) => AgentStatus::Ready {
            account: Some("subscription".into()),
        },
        Some(_) if keyed => AgentStatus::Ready {
            account: Some("apiKey".into()),
        },
        Some((_, said)) if says_signed_out(&said) => AgentStatus::SignedOut,
        Some(_) | None => AgentStatus::Unknown,
    }
}

pub(crate) async fn opencode_sign_in(providers: BTreeMap<String, String>) -> AgentStatus {
    let stored = crate::sessions::opencode::saved_credentials();
    let mut env_pairs: Vec<(String, String)> = OPENCODE_KEY_VARIABLES
        .iter()
        .chain(std::iter::once(&"OPENCODE_DISABLE_FREE_MODELS"))
        .filter_map(|name| {
            let value = sikemux_process::user_environment::shell_var(name)?;
            Some(((*name).to_owned(), value))
        })
        .collect();
    env_pairs.extend(providers);
    let environment = env_pairs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()));
    opencode_status(stored, environment)
}

fn parse_claude_status(text: &str) -> Option<AccountStatus> {
    let status: Value = serde_json::from_str(text.trim()).ok()?;
    let text_of = |key: &str| {
        status
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let method = text_of("authMethod").filter(|method| method != "none");
    Some(AccountStatus {
        signed_in: status
            .get("loggedIn")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        name: None,
        email: text_of("email"),
        plan: text_of("subscriptionType"),
        organization: text_of("orgName"),
        method: method.map(|method| {
            if method == "claude.ai" {
                "subscription".into()
            } else {
                method
            }
        }),
        sessions: None,
    })
}

/// `auth status` leaves the name out; Claude keeps it in the account's
/// `.claude.json`, which holds no credentials.
fn claude_account_name(config: &Value) -> Option<String> {
    let account = config.get("oauthAccount")?;
    ["displayName", "fullName"]
        .into_iter()
        .filter_map(|key| account.get(key).and_then(Value::as_str))
        .map(str::trim)
        .find(|name| !name.is_empty())
        .map(str::to_owned)
}

/// A team account goes by its organisation. A personal one's organisation is named after its email.
fn team_name(status: &AccountStatus) -> Option<String> {
    let team = matches!(status.plan.as_deref(), Some("team" | "enterprise"));
    (status.organization.clone()).filter(|organization| team && !organization.contains('@'))
}

fn parse_codex_status(result: &Value) -> AccountStatus {
    let account = result.get("account").filter(|account| !account.is_null());
    let text_of = |key: &str| {
        account
            .and_then(|account| account.get(key))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let method = text_of("type").map(|kind| match kind.as_str() {
        "chatgpt" => "subscription".to_owned(),
        _ => kind,
    });
    AccountStatus {
        signed_in: account.is_some(),
        name: None,
        email: text_of("email"),
        plan: text_of("planType"),
        organization: None,
        method,
        sessions: None,
    }
}

pub(crate) async fn claude_account(
    program: &Path,
    config_path: Option<&str>,
) -> Result<AccountStatus, String> {
    let mut command = cli("claude", program, config_path, BTreeMap::new());
    command
        .args(["auth", "status", "--json"])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(CHECK_TIMEOUT, command.output())
        .await
        .map_err(|_| "Claude took too long to say who is signed in".to_string())?
        .map_err(|_| "Could not ask Claude who is signed in".to_string())?;
    // A signed-out account still answers, with a failing exit code.
    let mut status = parse_claude_status(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| "Claude did not say who is signed in".to_string())?;
    if status.signed_in {
        let person = std::fs::read(claude_config_file(config_path, &BTreeMap::new()))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|config| claude_account_name(&config));
        status.name = team_name(&status).or(person);
    }
    Ok(status)
}

pub(crate) async fn codex_account(
    program: &Path,
    config_path: Option<&str>,
) -> Result<AccountStatus, String> {
    Ok(parse_codex_status(
        &codex_app_server(program, config_path, "account/read", "account").await?,
    ))
}

async fn account(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> Result<AccountStatus, String> {
    link_shared(provider, config_path);
    let kind = AgentKind::from_name(provider).ok_or(super::NO_ACCOUNTS)?;
    let mut status = match kind.ops().account(program, config_path) {
        Some(read) => read.await?,
        None => match check_sign_in(provider, program, config_path, providers).await {
            AgentStatus::Ready { account } => AccountStatus {
                signed_in: true,
                method: account,
                ..AccountStatus::default()
            },
            AgentStatus::SignedOut => AccountStatus::default(),
            AgentStatus::Broken { reason } => return Err(reason),
            _ => {
                return Err(format!(
                    "{} did not say who is signed in",
                    kind.entry().label
                ))
            }
        },
    };
    status.sessions =
        sessions_root(provider, config_path).map(|path| path.to_string_lossy().into_owned());
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_is_found_working_broken_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.path().join(name);
            write_executable(&path, body);
            path
        };
        let pi = script(
            "pi",
            "#!/bin/sh\n[ \"$1\" = --version ] && echo 'pi 1.0' && exit 0\nexit 64\n",
        );
        let broken = script(
            "omp",
            "#!/bin/sh\nprintf 'launcher missing\\n' >&2\nexit 127\n",
        );
        let spec = |provider: &str, path: &Path| AgentSpec {
            provider: provider.into(),
            executable_path: Some(path.to_string_lossy().into_owned()),
            config_path: None,
            environment_keys: Vec::new(),
        };

        assert_eq!(locate(&spec("pi", &pi)).await.0, Some(pi.clone()));
        let (program, failures) = locate(&spec("omp", &broken)).await;
        assert!(program.is_none());
        assert!(
            matches!(unfound(&failures), AgentStatus::Broken { reason } if reason.contains("launcher missing"))
        );
        let (program, _) = locate(&spec("grok", &dir.path().join("nowhere/grok"))).await;
        assert!(program.is_none());
    }

    #[test]
    fn statuses_read_as_a_state_and_its_details() {
        let ready = serde_json::to_value(AgentStatus::Ready {
            account: Some("subscription".into()),
        })
        .unwrap();
        assert_eq!(
            ready,
            serde_json::json!({ "state": "ready", "account": "subscription" })
        );
        assert_eq!(
            serde_json::to_value(AgentStatus::SignedOut).unwrap(),
            serde_json::json!({ "state": "signedOut" })
        );
        assert_eq!(
            serde_json::to_value(AgentStatus::Broken {
                reason: "exit 127".into()
            })
            .unwrap(),
            serde_json::json!({ "state": "broken", "reason": "exit 127" })
        );
    }

    /// A stand-in CLI that prints `says` and exits with `code` when its arguments start with
    /// `args`, and prints and exits as `otherwise` says for anything else.
    #[cfg(unix)]
    fn fake_cli(dir: &Path, answers: &[(&str, &str, i32)], otherwise: (&str, i32)) -> PathBuf {
        let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
        let mut script = String::from("#!/bin/sh\ncase \"$*\" in\n");
        for (args, says, code) in answers {
            let (exact, longer) = (quoted(args), quoted(&format!("{args} ")));
            let says = quoted(says);
            script.push_str(&format!(
                "  {exact}|{longer}*) printf '%s' {says}; exit {code};;\n"
            ));
        }
        let (says, code) = otherwise;
        script.push_str(&format!(
            "esac\nprintf '%s' {}; exit {code}\n",
            quoted(says)
        ));
        let path = dir.join("agent");
        write_executable(&path, &script);
        path
    }

    #[cfg(windows)]
    fn fake_cli(dir: &Path, answers: &[(&str, &str, i32)], otherwise: (&str, i32)) -> PathBuf {
        let quoted = |text: &str| format!("'{}'", text.replace('\'', "''"));
        let mut script = String::from(
            "\u{feff}[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n$a = $args -join ' '\n",
        );
        for (args, says, code) in answers {
            let (exact, longer) = (quoted(args), quoted(&format!("{args} ")));
            let says = quoted(says);
            script.push_str(&format!(
                "if ($a -eq {exact} -or $a.StartsWith({longer})) {{ [Console]::Out.Write({says}); exit {code} }}\n"
            ));
        }
        let (says, code) = otherwise;
        script.push_str(&format!(
            "[Console]::Out.Write({}); exit {code}\n",
            quoted(says)
        ));
        std::fs::write(dir.join("agent.ps1"), script).unwrap();
        let path = dir.join("agent.cmd");
        std::fs::write(
            &path,
            "@powershell -NoProfile -ExecutionPolicy Bypass -File \"%~dp0agent.ps1\" %*\r\n",
        )
        .unwrap();
        path
    }

    /// A shell writes the script, never this process: a child another test forks here while the
    /// file is open for writing keeps it open, and Linux then refuses to run it as "text file busy".
    #[cfg(unix)]
    fn write_executable(path: &Path, body: &str) {
        let written = sikemux_process::user_environment::command("/bin/sh")
            .args([
                "-c",
                r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#,
                "sh",
                body,
            ])
            .arg(path)
            .status()
            .unwrap();
        assert!(written.success(), "could not write {}", path.display());
    }

    #[tokio::test]
    async fn pi_is_asked_with_auth_check() {
        let dir = tempfile::tempdir().unwrap();
        let ready = fake_cli(dir.path(), &[("auth check", "", 0)], ("", 64));
        assert_eq!(
            check_sign_in("pi", &ready, None, BTreeMap::new()).await,
            AgentStatus::Ready { account: None }
        );
        for not_ready in [1, 2] {
            let signed_out = fake_cli(dir.path(), &[], ("", not_ready));
            assert_eq!(
                check_sign_in("pi", &signed_out, None, BTreeMap::new()).await,
                AgentStatus::SignedOut
            );
        }
        let older = fake_cli(dir.path(), &[], ("", 64));
        assert_eq!(
            check_sign_in("pi", &older, None, BTreeMap::new()).await,
            AgentStatus::Unknown
        );
    }

    #[tokio::test]
    async fn claude_answers_through_its_account_check() {
        let dir = tempfile::tempdir().unwrap();
        let signed_in = fake_cli(
            dir.path(),
            &[
                ("--version", "2.1.0 (Claude Code)\n", 0),
                (
                    "auth status",
                    "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"a@b.c\"}\n",
                    0,
                ),
            ],
            ("", 64),
        );
        assert_eq!(
            check_sign_in("claude", &signed_in, None, BTreeMap::new()).await,
            AgentStatus::Ready {
                account: Some("subscription".into())
            }
        );
        let other = tempfile::tempdir().unwrap();
        let signed_out = fake_cli(
            other.path(),
            &[("--version", "2.1.0 (Claude Code)\n", 0)],
            ("{\"loggedIn\":false,\"authMethod\":\"none\"}\n", 1),
        );
        assert_eq!(
            check_sign_in("claude", &signed_out, None, BTreeMap::new()).await,
            AgentStatus::SignedOut
        );
    }

    /// Codex 0.169 refuses `account/read` sent with `"params": null`, so Settings › Models said
    /// it could not ask who is signed in. A stand-in app server refuses it the same way.
    #[cfg(unix)]
    #[tokio::test]
    async fn codex_is_asked_who_is_signed_in_with_params_it_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join("codex");
        write_executable(
            &codex,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id";;
    *'"method":"account/read"'*'"params":null'*|*'"params":null'*'"method":"account/read"'*)
      printf '{"id":%s,"error":{"code":-32600,"message":"missing field params"}}\n' "$id";;
    *'"method":"account/read"'*)
      printf '{"id":%s,"result":{"account":{"type":"chatgpt","planType":"free"}}}\n' "$id";;
  esac
done
"#,
        );
        let account = codex_account(&codex, None).await.unwrap();
        assert!(account.signed_in);
        assert_eq!(account.method.as_deref(), Some("subscription"));
    }

    #[test]
    fn opencode_counts_its_credentials_and_provider_keys() {
        assert_eq!(
            opencode_status(Some(1), []),
            AgentStatus::Ready { account: None }
        );
        let none = Some(0);
        let free = AgentStatus::Ready {
            account: Some(FREE_MODELS.into()),
        };
        assert_eq!(opencode_status(none, []), free);
        assert_eq!(
            opencode_status(none, [("OPENCODE_DISABLE_FREE_MODELS", "1")]),
            AgentStatus::SignedOut
        );
        assert_eq!(
            opencode_status(none, [("OPENCODE_DISABLE_FREE_MODELS", "0")]),
            free
        );
        assert_eq!(
            opencode_status(none, [("OPENAI_API_KEY", "sk-test")]),
            AgentStatus::Ready {
                account: Some("apiKey".into())
            }
        );
        assert_eq!(
            opencode_status(none, [("OPENAI_API_KEY", " "), ("PATH", "/bin")]),
            free
        );
        assert_eq!(opencode_status(None, []), AgentStatus::Unknown);
    }

    #[test]
    fn claude_says_who_is_signed_in() {
        let status = parse_claude_status(
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"me@x.com","orgName":"Me","subscriptionType":"max"}"#,
        )
        .unwrap();
        assert!(status.signed_in);
        assert_eq!(status.email.as_deref(), Some("me@x.com"));
        assert_eq!(status.plan.as_deref(), Some("max"));
        assert_eq!(status.method.as_deref(), Some("subscription"));
        let out = parse_claude_status(r#"{"loggedIn":false,"authMethod":"none"}"#).unwrap();
        assert!(!out.signed_in);
        assert_eq!(out.method, None);
        assert_eq!(parse_claude_status("not json"), None);
    }

    #[test]
    fn claude_keeps_the_account_name_beside_the_sign_in() {
        let config =
            json!({ "oauthAccount": { "displayName": "Kishore", "fullName": "Kishore G" } });
        assert_eq!(claude_account_name(&config).as_deref(), Some("Kishore"));
        let full = json!({ "oauthAccount": { "displayName": " ", "fullName": "Kishore G" } });
        assert_eq!(claude_account_name(&full).as_deref(), Some("Kishore G"));
        assert_eq!(claude_account_name(&json!({ "projects": {} })), None);
    }

    #[test]
    fn codex_says_who_is_signed_in() {
        let status = parse_codex_status(&json!({
            "account": { "type": "chatgpt", "email": "me@x.com", "planType": "pro" },
            "requiresOpenaiAuth": true,
        }));
        assert!(status.signed_in);
        assert_eq!(status.plan.as_deref(), Some("pro"));
        assert_eq!(status.method.as_deref(), Some("subscription"));
        let key = parse_codex_status(&json!({ "account": { "type": "apiKey" } }));
        assert_eq!(key.method.as_deref(), Some("apiKey"));
        assert!(!parse_codex_status(&json!({ "account": null })).signed_in);
    }

    #[tokio::test]
    async fn status_checks_do_not_starve_binary_discovery_probes() {
        let mut held = Vec::new();
        for _ in 0..STATUS_CONCURRENCY {
            held.push(status_turn().await.unwrap());
        }
        let discovery_turn =
            tokio::time::timeout(Duration::from_millis(200), discovery::probe_turn()).await;
        assert!(
            discovery_turn.is_ok(),
            "status permits must not block binary discovery probes"
        );
    }
}
