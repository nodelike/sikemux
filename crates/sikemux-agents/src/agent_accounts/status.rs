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

use serde_json::Value;
use sikemux_process::sync::Locked;
pub use sikemux_view::agent_accounts::{
    AccountStatus, CliStatus as AgentStatus, FREE_MODELS, NEEDS_SIGN_IN,
};

use super::antigravity;
use super::folders::{claude_config_file, link_shared, sessions_root};
use super::last_known;
use super::usage::codex_app_server;
use super::{cli, key};
use crate::agent_catalog::{self, AgentKind};
use crate::launch::{discovery, AgentSpec};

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
    if let Some(Ok(account)) = &checked.account {
        last_known::heard(provider, config_path, account);
    }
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
    if status.is_signed_out() {
        kept.checked.account = None;
    }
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
        let mut checked = ask_account(provider, program, config_path, providers).await;
        if let Some(Ok(account)) = &mut checked.account {
            if !account.signed_in {
                last_known::fill(provider, config_path, account);
            }
        }
        return checked;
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
        Ok(_) => AgentStatus::signed_out(),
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
        Some(1 | 2) => AgentStatus::signed_out(),
        _ => AgentStatus::Unknown,
    }
}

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
        Some(_) if free_models_off => AgentStatus::signed_out(),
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

const MAX_ANTIGRAVITY_REASON_CHARS: usize = 280;

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{07}' || (next == '\u{1b}' && chars.peek() == Some(&'\\')) {
                        if next == '\u{1b}' {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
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

/// Whether `agy models` failed because Google rejected the signed-in account
/// (eligibility, billing plan, org/region gate, onboarding) rather than missing
/// or expired credentials.
fn antigravity_account_blocked(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "eligibility",
        "not eligible",
        "ineligible",
        "billing plan",
        "plan selection",
        "select a plan",
        "not enabled",
        "waitlist",
        "not available in your country",
        "not available in your region",
        "terms of service",
        "workspace admin",
        "disabled for your organization",
        "verify your account",
        "validation_required",
        "do not have a valid license",
        "subscription_required",
        "#3501",
        "onboarding",
    ]
    .iter()
    .any(|phrase| said.contains(phrase))
}

fn strip_error_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    if trimmed
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("error:"))
    {
        trimmed.get(6..).map_or(trimmed, str::trim_start)
    } else {
        trimmed
    }
}

fn antigravity_reason(cleaned: &str) -> Option<String> {
    let lines: Vec<&str> = cleaned
        .lines()
        .map(|line| line.rsplit('\r').next().unwrap_or(line).trim())
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let start = if lines.len() > 3 {
        lines
            .iter()
            .position(|line| antigravity_account_blocked(line))
            .unwrap_or(0)
    } else {
        0
    };
    let mut joined = lines
        .iter()
        .skip(start)
        .take(3)
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                strip_error_prefix(line)
            } else {
                *line
            }
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if joined.is_empty() {
        return None;
    }
    if joined.chars().count() > MAX_ANTIGRAVITY_REASON_CHARS {
        let end = joined
            .char_indices()
            .nth(MAX_ANTIGRAVITY_REASON_CHARS - 1)
            .map(|(index, _)| index)
            .unwrap_or(joined.len());
        joined.truncate(end);
        while joined.ends_with(char::is_whitespace) {
            joined.pop();
        }
        joined.push('…');
    }
    Some(joined)
}

fn antigravity_models_status(exit_code: Option<i32>, said: &str, keyed: bool) -> AgentStatus {
    if exit_code == Some(0) {
        return AgentStatus::Ready {
            account: Some("subscription".into()),
        };
    }
    if keyed {
        return AgentStatus::Ready {
            account: Some("apiKey".into()),
        };
    }
    let cleaned = strip_ansi(said);
    if antigravity_account_blocked(&cleaned) {
        return AgentStatus::SignedOut {
            reason: antigravity_reason(&cleaned),
        };
    }
    if says_signed_out(&cleaned) {
        return AgentStatus::signed_out();
    }
    AgentStatus::Unknown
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
    ask_account(provider, program, config_path, BTreeMap::new())
        .await
        .status
}

pub(crate) async fn pi_sign_in(program: &Path, config_path: Option<&str>) -> AgentStatus {
    match exit_code_and_output("pi", program, config_path, &["auth", "check", "--json"]).await {
        Some((code, _)) => pi_status(code),
        None => AgentStatus::Unknown,
    }
}

pub(crate) async fn empryo_sign_in(
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> AgentStatus {
    let command = cli("empryo", program, config_path, providers);
    let Some((Some(0), said)) = answered(command, &["--list-providers"]).await else {
        return AgentStatus::Unknown;
    };
    let mut subscription_ready = false;
    let mut any_ready = false;
    let mut any_no_key = false;
    for line in said.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        match (parts.next(), parts.next()) {
            (Some("Ready"), _) => {
                any_ready = true;
                if name.eq_ignore_ascii_case("subscriptions") {
                    subscription_ready = true;
                }
            }
            (Some("No"), Some("key")) => {
                any_no_key = true;
            }
            _ => {}
        }
    }
    if any_ready {
        AgentStatus::Ready {
            account: Some(if subscription_ready {
                "subscription".into()
            } else {
                "apiKey".into()
            }),
        }
    } else if any_no_key {
        AgentStatus::signed_out()
    } else {
        AgentStatus::Unknown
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
            return AgentStatus::signed_out();
        }
        let Ok(question) = account.question(&mut command) else {
            return AgentStatus::Unknown;
        };
        return match answered(command, &["models"]).await {
            Some(_) if !question.on_file_store() => AgentStatus::Unknown,
            Some((code, said)) => antigravity_models_status(code, &said, false),
            None => AgentStatus::Unknown,
        };
    }
    if let Some((name, value)) = antigravity::file_store(None) {
        command.env(name, value);
    }
    let keyed = providers
        .get("GEMINI_API_KEY")
        .is_some_and(|key| !key.trim().is_empty());
    match answered(command, &["models"]).await {
        Some((code, said)) => antigravity_models_status(code, &said, keyed),
        None => AgentStatus::Unknown,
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
        // A personal account's organisation is named after its whole email.
        organization: text_of("orgName").filter(|name| !name.contains('@')),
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
        .find_map(advertised_name)
}

/// A name an agent or its backend gives an account, when it is fit to draw on one line.
pub(crate) fn advertised_name(given: &str) -> Option<String> {
    let name = given.trim();
    (!name.is_empty() && name.len() <= 100 && !name.contains(char::is_control))
        .then(|| name.to_owned())
}

/// A team account goes by its organisation.
fn team_name(status: &AccountStatus) -> Option<String> {
    let team = matches!(status.plan.as_deref(), Some("team" | "enterprise"));
    status.organization.clone().filter(|_| team)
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
    let workspace = text_of("workspaceName").and_then(|name| advertised_name(&name));
    AccountStatus {
        signed_in: account.is_some(),
        name: workspace.clone(),
        email: text_of("email"),
        plan: text_of("planType"),
        organization: workspace,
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
    let mut status = parse_codex_status(
        &codex_app_server(program, config_path, "account/read", "account").await?,
    );
    if let (None, Some(email)) = (&status.name, &status.email) {
        let home = match config_path {
            Some(folder) => Some(sikemux_process::paths::account_dir(folder)),
            None => AgentKind::Codex.home_root(),
        };
        status.name = home.and_then(|home| codex_person_in(&home, email));
    }
    Ok(status)
}

/// The person's name in the identity token Codex saved, when it is still about `email`.
fn codex_person_in(home: &Path, email: &str) -> Option<String> {
    use base64::Engine as _;

    let saved: Value = serde_json::from_slice(&std::fs::read(home.join("auth.json")).ok()?).ok()?;
    let token = saved.pointer("/tokens/id_token")?.as_str()?;
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token.split('.').nth(1)?)
        .ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    (claims.get("email")?.as_str() == Some(email)).then_some(())?;
    advertised_name(claims.get("name")?.as_str()?)
}

#[derive(serde::Deserialize)]
struct AntigravityOAuthEmail {
    id_token_email: Option<String>,
    email: Option<String>,
    token: Option<MaybeNestedEmail>,
    user: Option<MaybeNestedEmail>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum MaybeNestedEmail {
    Obj(AntigravityNestedEmail),
    Other(serde::de::IgnoredAny),
}

impl MaybeNestedEmail {
    fn as_obj(&self) -> Option<&AntigravityNestedEmail> {
        match self {
            Self::Obj(obj) => Some(obj),
            Self::Other(_) => None,
        }
    }
}

#[derive(serde::Deserialize)]
struct AntigravityNestedEmail {
    id_token_email: Option<String>,
    email: Option<String>,
}

fn valid_account_email(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 254
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let (local, domain) = trimmed.split_once('@')?;
    if local.is_empty() || domain.is_empty() || domain.contains('@') || !domain.contains('.') {
        return None;
    }
    Some(trimmed.to_owned())
}

fn antigravity_email_from_log_text(text: &str) -> Option<String> {
    const MARKERS: [&str; 2] = [
        "applyAuthResult: email=",
        "OAuth: authenticated successfully as ",
    ];
    let mut found = None;
    for line in text.lines() {
        for marker in MARKERS {
            if let Some((_, rest)) = line.rsplit_once(marker) {
                let candidate = rest
                    .split(|ch: char| {
                        ch.is_whitespace() || matches!(ch, ',' | ')' | ']' | '"' | '\'')
                    })
                    .next()
                    .unwrap_or_default();
                if let Some(email) = valid_account_email(candidate) {
                    found = Some(email);
                }
            }
        }
    }
    found
}

/// Reads the signed-in Google email for an Antigravity profile from its local metadata or
/// recent `agy` CLI logs, without touching credentials or triggering Keychain prompts.
pub(crate) fn antigravity_email_in(gemini_dir: &Path) -> Option<String> {
    let token_files = [
        gemini_dir.join("antigravity-cli/antigravity-oauth-token"),
        gemini_dir.join("antigravity-acp/antigravity-oauth-token"),
        gemini_dir.join("antigravity-acp/acp_token.json"),
    ];
    for path in token_files {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(meta) = sikemux_base::json::from_slice::<AntigravityOAuthEmail>(&bytes) {
                let email = [
                    meta.id_token_email.as_deref(),
                    meta.token
                        .as_ref()
                        .and_then(MaybeNestedEmail::as_obj)
                        .and_then(|t| t.id_token_email.as_deref()),
                    meta.email.as_deref(),
                    meta.token
                        .as_ref()
                        .and_then(MaybeNestedEmail::as_obj)
                        .and_then(|t| t.email.as_deref()),
                    meta.user
                        .as_ref()
                        .and_then(MaybeNestedEmail::as_obj)
                        .and_then(|u| u.email.as_deref()),
                ]
                .into_iter()
                .flatten()
                .find_map(valid_account_email);
                if email.is_some() {
                    return email;
                }
            }
        }
    }

    let cli_dir = gemini_dir.join("antigravity-cli");
    if let Ok(text) = std::fs::read_to_string(cli_dir.join("cli.log")) {
        if let Some(email) = antigravity_email_from_log_text(&text) {
            return Some(email);
        }
    }

    let log_dir = cli_dir.join("log");
    let mut names: Vec<String> = std::fs::read_dir(&log_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with("cli-") && name.ends_with(".log"))
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    for name in names.into_iter().take(20) {
        if let Ok(text) = std::fs::read_to_string(log_dir.join(name)) {
            if let Some(email) = antigravity_email_from_log_text(&text) {
                return Some(email);
            }
        }
    }
    None
}

async fn antigravity_email(config_path: Option<&str>) -> Option<String> {
    let gemini_dir = match config_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(folder) => sikemux_process::paths::account_dir(folder),
        None => sikemux_process::paths::home()?.join(".gemini"),
    };
    sikemux_base::runtime::spawn_blocking(move || antigravity_email_in(&gemini_dir))
        .await
        .ok()
        .flatten()
}

fn antigravity_person(config_path: Option<&str>) -> (Option<String>, Option<String>) {
    match antigravity::added(config_path) {
        Ok(None) => {}
        Ok(Some(added)) if added.signed_in() => {}
        Ok(Some(_)) | Err(_) => return (None, None),
    }
    let Some(gemini_dir) = (match config_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(folder) => Some(sikemux_process::paths::account_dir(folder)),
        None => sikemux_process::paths::home().map(|home| home.join(".gemini")),
    }) else {
        return (None, None);
    };
    let email = antigravity_email_in(&gemini_dir);
    let name = email
        .as_deref()
        .and_then(crate::sessions::antigravity::cached_name);
    (name, email)
}

/// The name and email an agent keeps in its own files, for those that tell no one else.
pub fn person(provider: &str, config_path: Option<&str>) -> (Option<String>, Option<String>) {
    match AgentKind::from_name(provider) {
        Some(AgentKind::Antigravity) => antigravity_person(config_path),
        Some(AgentKind::Grok) => super::plan_limits::grok_person(config_path),
        Some(AgentKind::Opencode) => (None, crate::sessions::opencode::account_email()),
        _ => (None, None),
    }
}

async fn ask_account(
    provider: &str,
    program: &Path,
    config_path: Option<&str>,
    providers: BTreeMap<String, String>,
) -> Checked {
    link_shared(provider, config_path);
    let Some(kind) = AgentKind::from_name(provider) else {
        return Checked {
            status: AgentStatus::Unknown,
            account: Some(Err(super::NO_ACCOUNTS.to_owned())),
        };
    };
    let sessions =
        sessions_root(provider, config_path).map(|path| path.to_string_lossy().into_owned());
    if let Some(read) = kind.ops().account(program, config_path) {
        let account = read.await.map(|mut status| {
            status.sessions = sessions;
            status
        });
        return Checked {
            status: sign_in_of(&account),
            account: Some(account),
        };
    }
    let status = check_sign_in(provider, program, config_path, providers).await;
    let account = match &status {
        AgentStatus::Ready { account } => {
            let keyed = account.as_deref() == Some("apiKey");
            let (name, email) = match kind {
                AgentKind::Antigravity if !keyed => {
                    let email = match antigravity_email(config_path).await {
                        Some(email) => Some(email),
                        None => {
                            crate::sessions::antigravity::oauth_account_email(config_path).await
                        }
                    };
                    let name = match &email {
                        Some(email) => {
                            crate::sessions::antigravity::account_name(config_path, email).await
                        }
                        None => None,
                    };
                    (name, email)
                }
                _ if !keyed => person(provider, config_path),
                _ => (None, None),
            };
            Ok(AccountStatus {
                signed_in: true,
                name,
                email,
                method: account.clone(),
                sessions,
                ..AccountStatus::default()
            })
        }
        AgentStatus::SignedOut { .. } => Ok(AccountStatus {
            sessions,
            ..AccountStatus::default()
        }),
        AgentStatus::Broken { reason } => Err(reason.clone()),
        AgentStatus::Missing | AgentStatus::Unknown => Err(format!(
            "{} did not say who is signed in",
            kind.entry().label
        )),
    };
    Checked {
        status,
        account: Some(account),
    }
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
