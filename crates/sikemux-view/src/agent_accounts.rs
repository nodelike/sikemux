use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

const MAX_PROFILES: usize = 64;
const MAX_TEXT: usize = 4_096;

/// What the ids of the accounts each agent starts with begin with.
pub const BUILT_IN: &str = "builtin-";

/// How a refusal for a signed-out agent ends.
pub const NEEDS_SIGN_IN: &str = " and needs signing in first";

/// The `account` of an agent that is ready only on its free models, with no sign-in or key.
pub const FREE_MODELS: &str = "freeModels";

/// Unavailable reasons for accounts whose subscription or status cannot currently be used.
pub const SUBSCRIPTION_PAST_DUE: &str = "Subscription payment is past due";
pub const SUBSCRIPTION_EXPIRED: &str = "Subscription has ended";
pub const ACCOUNT_NEEDS_VERIFICATION: &str = "Account needs Google verification";
pub const LICENSE_REQUIRED: &str = "Account has no valid license";

/// Whether an account auth method or kind represents direct API-key billing (`apiKey` / `api_key`).
pub fn is_api_key_auth(kind: Option<&str>) -> bool {
    let Some(kind) = kind.map(str::trim).filter(|kind| !kind.is_empty()) else {
        return false;
    };
    kind.eq_ignore_ascii_case("apikey") || kind.eq_ignore_ascii_case("api_key")
}

/// Whether `plan` names an unpaid Free tier for a subscription-gated provider (`codex`, `claude`).
pub fn is_unpaid_free_plan_tier(provider: &str, plan: Option<&str>) -> bool {
    if !matches!(provider, "codex" | "claude") {
        return false;
    }
    let Some(plan) = plan.map(str::trim).filter(|plan| !plan.is_empty()) else {
        return false;
    };
    matches!(
        plan.to_ascii_lowercase().as_str(),
        "free" | "free_workspace" | "claude_free"
    )
}

/// Whether only the person ever moves `provider`'s running chats between its accounts.
pub fn by_hand(provider: &str) -> bool {
    crate::agent_catalog::BUILT_IN_AGENTS
        .iter()
        .find(|agent| agent.kind == provider)
        .is_some_and(|agent| agent.accounts_by_hand)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    pub accent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    /// The account folder, or a config file in it; the agent's default when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment_keys: Vec<String>,
}

impl Profile {
    /// The agent's own display label; custom profile names are not supported.
    pub fn canonical_name(&self) -> String {
        crate::agent_catalog::BUILT_IN_AGENTS
            .iter()
            .find(|agent| agent.kind == self.provider)
            .map(|agent| agent.label.to_owned())
            .unwrap_or_else(|| self.provider.clone())
    }

    /// Replaces any legacy custom profile name with the agent's canonical label.
    pub fn strip_custom_name(&mut self) -> bool {
        let canonical = self.canonical_name();
        if self.name == canonical {
            false
        } else {
            self.name = canonical;
            true
        }
    }

    /// Who the account is signed in as.
    pub fn identity(&self, status: Option<&AccountStatus>) -> Identity {
        Identity::new(self.canonical_name(), status)
    }

    /// What the account is called everywhere: [`Identity::label`].
    pub fn shown_name(&self, status: Option<&AccountStatus>) -> String {
        self.identity(status).label()
    }
}

/// Who an account is, or was when it was last signed in, in its agent's own words. Its email is
/// whole here, so draw only what `label`, `short` or [`masked`] make of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    agent: String,
    /// The person, team or plan the agent names the account by; never an email or the agent itself.
    pub name: Option<String>,
    pub email: Option<String>,
    /// The name is a team's or a plan's, so its first word alone would not say which.
    whole: bool,
}

impl Identity {
    pub fn new(agent: String, status: Option<&AccountStatus>) -> Self {
        let Some(status) = status else {
            return Self {
                agent,
                ..Self::default()
            };
        };
        let given = |text: &Option<String>| {
            let text = text.as_deref()?.trim();
            (!text.is_empty()).then(|| text.to_owned())
        };
        let names = |text: String| {
            (!text.contains('@') && !text.eq_ignore_ascii_case(&agent)).then_some(text)
        };
        let name = given(&status.name).and_then(names);
        let organization = || {
            status
                .organization_name()
                .map(str::to_owned)
                .and_then(names)
        };
        let plan = || {
            given(&status.plan)
                .filter(|plan| status.signed_in && plan != "unknown")
                .map(|plan| plan_words(&plan))
                .and_then(names)
        };
        // Some agents put the email where the name goes.
        let named_by_email = || {
            [&status.name, &status.organization]
                .into_iter()
                .filter_map(given)
                .find(|text| text.contains('@') && !text.contains(char::is_whitespace))
        };
        let email = given(&status.email).or_else(named_by_email);
        let whole = name.is_none() || name == organization();
        // A plan tells no two accounts apart, so it stands in only when there is no email either.
        let plan = || email.is_none().then(plan).flatten();
        Self {
            name: name.or_else(organization).or_else(plan),
            email,
            agent,
            whole,
        }
    }

    /// Takes `name` as the person's when the sign-in gave none.
    pub fn name_or(&mut self, name: Option<&str>) {
        if let (None, Some(name)) = (&self.name, name) {
            self.name = Some(name.to_owned());
            self.whole = false;
        }
    }

    /// The same account by its person's first name, for where a surname would crowd out the email.
    #[must_use]
    pub fn by_first_name(mut self) -> Self {
        if !self.whole {
            self.name = (self.name.as_deref())
                .and_then(|name| name.split_whitespace().next())
                .map(str::to_owned);
        }
        self
    }

    pub fn masked_email(&self) -> Option<String> {
        self.email.as_deref().map(masked_email)
    }

    /// `Vikas · vik…s@gmail.com`, or the half the agent gives, else the agent's own name.
    pub fn label(&self) -> String {
        match (&self.name, self.masked_email()) {
            (Some(name), Some(email)) => format!("{name} · {email}"),
            (Some(name), None) => name.clone(),
            (None, Some(email)) => email,
            (None, None) => self.agent.clone(),
        }
    }

    /// The least that tells the account from `others` of its agent: its name, else its email.
    pub fn short<'a>(&self, others: impl IntoIterator<Item = &'a Identity>) -> String {
        match &self.name {
            Some(name) if others.into_iter().all(|other| other.name != self.name) => name.clone(),
            _ => self.masked_email().unwrap_or_else(|| self.label()),
        }
    }
}

/// A plan as people read it: `self_serve_business` is `Self Serve Business`.
pub fn plan_words(plan: &str) -> String {
    plan.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut letters = part.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// An email cut to what tells accounts apart: `vik` and `s@gmail.com`.
pub fn masked(mail: &str) -> (String, String) {
    let (local, domain) = mail.split_once('@').unwrap_or((mail, ""));
    let letters: Vec<char> = local.chars().collect();
    let start = letters.iter().take(3.min(letters.len() / 2)).collect();
    let last = letters.last().filter(|_| letters.len() > 4);
    let end = last.into_iter().collect::<String>();
    match domain {
        "" => (start, end),
        domain => (start, format!("{end}@{domain}")),
    }
}

/// `masked` as one text.
pub fn masked_email(mail: &str) -> String {
    let (start, end) = masked(mail);
    format!("{start}…{end}")
}

/// An email in at most `letters`: hidden as `masked` does, and when still too long cut once in the
/// middle, as `mar…traders.com`.
pub fn masked_within(mail: &str, letters: usize) -> String {
    let whole = masked_email(mail);
    if whole.chars().count() <= letters {
        return whole;
    }
    let (start, end) = masked(mail);
    let room = letters.saturating_sub(start.chars().count() + 1);
    let over = end.chars().count().saturating_sub(room);
    let tail: String = end.chars().skip(over).collect();
    format!("{start}…{}", tail.trim_start_matches(['.', '-', '@']))
}

/// Every profile, and which one each agent starts on, by provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub selected: BTreeMap<String, String>,
    /// Whether each new chat starts on the account whose week ends soonest, and a chat at a
    /// usage limit carries on in the account with the most left. On unless the person turns
    /// it off; a chat never moves to another agent's account. Read it with [`Book::smart_for`].
    #[serde(default = "smart_by_default")]
    pub smart: bool,
    /// The accounts new chats in a project may start on, by the project's folder, so a work
    /// project never lands on a personal account. A project not listed takes any.
    #[serde(default)]
    pub projects: BTreeMap<String, Vec<String>>,
}

fn smart_by_default() -> bool {
    true
}

impl Default for Book {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            selected: BTreeMap::new(),
            smart: smart_by_default(),
            projects: BTreeMap::new(),
        }
    }
}

impl Book {
    /// Whether smart accounts picks among `provider`'s accounts at chat start.
    pub fn smart_for(&self, _provider: &str) -> bool {
        self.smart
    }

    /// Whether a running chat of `provider` switches accounts by itself at a usage limit.
    pub fn auto_switches(&self, provider: &str) -> bool {
        self.smart && !by_hand(provider)
    }

    pub fn check(&self) -> Result<(), String> {
        let long = |text: &str| text.len() > MAX_TEXT;
        let oversized = self.profiles.iter().any(|profile| {
            [
                &profile.id,
                &profile.name,
                &profile.provider,
                &profile.accent,
            ]
            .into_iter()
            .chain(profile.executable_path.as_ref())
            .chain(profile.config_path.as_ref())
            .chain(&profile.environment_keys)
            .any(|text| long(text))
                || profile.environment_keys.len() > 64
        });
        let selected = |(provider, id): (&String, &String)| long(provider) || long(id);
        let oversized = oversized || self.selected.iter().any(selected);
        let listed = |(project, ids): (&String, &Vec<String>)| {
            long(project) || ids.len() > MAX_PROFILES || ids.iter().any(|id| long(id))
        };
        let oversized = oversized || self.projects.iter().any(listed);
        let many = [self.selected.len(), self.projects.len()]
            .into_iter()
            .any(|len| len > MAX_PROFILES);
        if self.profiles.len() > MAX_PROFILES || oversized || many {
            return Err("the app sent more agent accounts than the core keeps".into());
        }
        Ok(())
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// Strips any legacy custom profile names from every kept profile.
    pub fn strip_custom_names(&mut self) -> bool {
        let mut changed = false;
        for profile in &mut self.profiles {
            if profile.strip_custom_name() {
                changed = true;
            }
        }
        changed
    }

    /// Keeps `profile`, in place of the one with its id. A selection of it
    /// for another provider goes.
    pub fn save(&mut self, mut profile: Profile) {
        profile.strip_custom_name();
        self.selected
            .retain(|provider, id| id != &profile.id || provider == &profile.provider);
        self.profiles.retain(|kept| kept.id != profile.id);
        self.profiles.push(profile);
    }

    /// The book as clients read it: first the account each agent starts with, where the book has
    /// none for it yet, as it keeps only what the person changed.
    pub fn with_built_ins(mut self) -> Self {
        self.strip_custom_names();
        let built_ins: Vec<Profile> = crate::agent_catalog::BUILT_IN_AGENTS
            .iter()
            .filter(|agent| agent.accounts)
            .filter_map(|agent| {
                let id = format!("{BUILT_IN}{}", agent.kind);
                (!self.profiles.iter().any(|profile| profile.id == id)).then(|| Profile {
                    id,
                    name: agent.label.to_owned(),
                    provider: agent.kind.to_owned(),
                    accent: agent.brand.to_owned(),
                    executable_path: None,
                    config_path: None,
                    environment_keys: Vec::new(),
                })
            })
            .collect();
        self.profiles.splice(0..0, built_ins);
        self
    }

    /// Forgets the account, and that it was chosen. A built-in one stays.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        if id.starts_with(BUILT_IN) {
            return Err("a built-in account cannot be removed".into());
        }
        self.profiles.retain(|profile| profile.id != id);
        self.selected.retain(|_, selected| selected != id);
        for ids in self.projects.values_mut() {
            ids.retain(|kept| kept != id);
        }
        self.projects.retain(|_, ids| !ids.is_empty());
        Ok(())
    }

    /// Whether a new chat working in `cwd` may start on the account `id`: always, unless the
    /// project holding `cwd` lists the accounts it uses.
    pub fn allowed_in(&self, cwd: &Path, id: &str) -> bool {
        let project = (self.projects.iter())
            .filter(|(folder, _)| cwd.starts_with(folder))
            .max_by_key(|(folder, _)| folder.len());
        project.is_none_or(|(_, ids)| ids.iter().any(|allowed| allowed == id))
    }

    /// The account `provider`'s agents run on when none is named: the one
    /// chosen, else the built-in one.
    pub fn chosen(&self, provider: &str) -> String {
        self.selected
            .get(provider)
            .cloned()
            .unwrap_or_else(|| format!("{BUILT_IN}{provider}"))
    }

    /// The account `provider`'s agents run on: the chosen one, else its first. Ask the book
    /// `with_built_ins` gives, since the choice falls back to a built-in account.
    pub fn in_use(&self, provider: &str) -> Option<&Profile> {
        let chosen = self.chosen(provider);
        let accounts = || (self.profiles.iter()).filter(|profile| profile.provider == provider);
        accounts()
            .find(|profile| profile.id == chosen)
            .or_else(|| accounts().next())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum CliStatus {
    /// No binary was found.
    Missing,
    /// A binary was found but does not run.
    Broken { reason: String },
    /// Installed, with no usable credentials. `reason` carries an account-level rejection such
    /// as eligibility or billing plan selection when the CLI reported one.
    SignedOut {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Installed and signed in. `account` is the kind of sign-in when the CLI says, never who.
    #[serde(rename_all = "camelCase")]
    Ready { account: Option<String> },
    /// The agent has no reliable way to say whether it is signed in.
    Unknown,
}

impl CliStatus {
    pub const fn signed_out() -> Self {
        Self::SignedOut { reason: None }
    }

    pub fn is_signed_out(&self) -> bool {
        matches!(self, Self::SignedOut { .. })
    }

    /// What a device is told: `ready`, `signedOut` and so on.
    pub fn state(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Broken { .. } => "broken",
            Self::SignedOut { .. } => "signedOut",
            Self::Ready { .. } => "ready",
            Self::Unknown => "unknown",
        }
    }

    /// Why an agent labelled `label` cannot be started now, if it cannot.
    pub fn refusal(&self, label: &str) -> Option<String> {
        match self {
            Self::Missing => Some(format!("{label} is not installed on this host")),
            Self::SignedOut {
                reason: Some(reason),
            } => Some(format!("{label}: {reason}{NEEDS_SIGN_IN}")),
            Self::SignedOut { reason: None } => {
                Some(format!("{label} is signed out on this host{NEEDS_SIGN_IN}"))
            }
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

impl AccountStatus {
    /// The organisation as it may be shown: Claude names a personal one after the whole email.
    pub fn organization_name(&self) -> Option<&str> {
        let name = self.organization.as_deref()?.trim();
        (!name.is_empty() && !name.contains('@')).then_some(name)
    }

    /// Whether this sign-in is on an unpaid Free tier rather than a paid subscription or API key.
    pub fn is_unpaid_free_plan(&self, provider: &str) -> bool {
        !is_api_key_auth(self.method.as_deref())
            && is_unpaid_free_plan_tier(provider, self.plan.as_deref())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum UsageResetAt {
    Unix(u64),
    Iso(String),
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub label: String,
    /// The model or limit the window is for, such as Opus; none for the whole plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub used_percent: f64,
    pub resets_at: Option<UsageResetAt>,
    pub window_minutes: Option<u64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub provider: String,
    pub plan: Option<String>,
    /// The plan as its provider names it to the person, such as Claude's "Ultra" or Codex's "Pro".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    pub windows: Vec<UsageWindow>,
    pub unavailable_reason: Option<String>,
    /// The limit resets the account holds; none when its provider offers it none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<Resets>,
    /// Read in one small request rather than by booting the CLI, so it may be read again soon.
    #[serde(skip)]
    pub light: bool,
}

/// Limit resets an account was given, by kind.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Resets {
    pub left: u32,
    pub kinds: Vec<ResetKind>,
}

/// Resets of one kind, such as Claude's weekly or Fable resets.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResetKind {
    /// The grant spending one uses: the kind's first to run out. None when the agent chooses.
    pub id: Option<String>,
    pub label: String,
    pub left: u32,
    /// When the first of them expires, in Unix milliseconds; none when none do.
    pub use_by: Option<u64>,
    /// The label of the window one refills; none when one starts every used-up window over.
    pub window: Option<String>,
    /// Whether one can be spent now. Claude holds a reset back while it cools down after one
    /// was used, or until the limit it refills is reached.
    #[serde(default)]
    pub usable: bool,
}

/// What spending a reset did.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum ResetOutcome {
    /// The account's used-up windows started over.
    Reset,
    /// No window was far enough along to reset, so none was spent.
    NothingToReset,
    /// The account holds no resets.
    NoReset,
}

impl UsageResetAt {
    /// When the window starts again, in Unix milliseconds. A CLI may give the seconds as
    /// digits in a string.
    pub fn unix_ms(&self) -> Option<u64> {
        match self {
            Self::Unix(seconds) => seconds.checked_mul(1000),
            Self::Iso(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
                text.parse::<u64>().ok()?.checked_mul(1000)
            }
            Self::Iso(text) => {
                let at = OffsetDateTime::parse(text, &Rfc3339).ok()?;
                u64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()
            }
        }
    }
}

impl UsageWindow {
    /// A window of `duration`, such as 7d, over `scope`, labelled as the person reads it.
    pub fn new(
        scope: Option<&str>,
        duration: &str,
        used_percent: f64,
        resets_at: Option<UsageResetAt>,
        window_minutes: Option<u64>,
    ) -> Self {
        Self {
            label: match scope {
                Some(scope) => format!("{scope} · {duration}"),
                None => duration.to_owned(),
            },
            scope: scope.map(str::to_owned),
            used_percent: used_percent.clamp(0.0, 100.0),
            resets_at,
            window_minutes,
        }
    }

    /// Whether the window has started over since it was read, so its numbers are the last
    /// window's.
    pub fn is_past_reset(&self, now_ms: u64) -> bool {
        (self.resets_at.as_ref())
            .and_then(UsageResetAt::unix_ms)
            .is_some_and(|reset| reset <= now_ms)
    }

    /// How much of the window is used at `now_ms`: nothing once it has started over.
    pub fn used_at(&self, now_ms: u64) -> f64 {
        if self.is_past_reset(now_ms) {
            0.0
        } else {
            self.used_percent.clamp(0.0, 100.0)
        }
    }
}

/// Whether a window's `scope` applies to `model`, matching both direct model scopes (such as
/// `"Fable"` or `"GPT-5.3-Codex-Spark"`) and grouped scopes (such as `"Claude and GPT"`).
fn scope_matches_model(scope: &str, model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    let scope = scope.trim().to_ascii_lowercase();
    if model.is_empty() || scope.is_empty() {
        return false;
    }
    if model.contains(&scope) || scope.contains(&model) {
        return true;
    }
    scope
        .split([',', '/', '&', '+'])
        .flat_map(|part| part.split(" and "))
        .flat_map(|part| part.split(" or "))
        .map(|part| {
            part.trim()
                .trim_end_matches(" models")
                .trim_end_matches(" model")
                .trim()
        })
        .filter(|part| part.len() >= 2)
        .any(|part| model.contains(part) || part.contains(&model))
}

impl Usage {
    /// The plan's own week: its first week-long window, before any one model's.
    pub fn week(&self) -> Option<&UsageWindow> {
        (self.windows.iter()).find(|window| window.window_minutes == Some(10_080))
    }

    /// The plan's five-hour session window.
    pub fn session(&self) -> Option<&UsageWindow> {
        (self.windows.iter())
            .find(|window| window.window_minutes == Some(300) && window.scope.is_none())
    }

    /// The windows that say whether the account has room.
    pub fn deciding(&self) -> impl Iterator<Item = &UsageWindow> {
        self.windows.iter()
    }

    /// The usage windows governing `model` on this account, the plan-wide ones when it is unknown.
    /// Antigravity keeps independent quota pools per model group (Gemini unscoped vs third-party
    /// scoped), whereas other providers enforce plan-wide windows alongside model-scoped ones.
    pub fn governing(&self, model: Option<&str>) -> Vec<&UsageWindow> {
        let model = model.map(str::trim).filter(|model| !model.is_empty());
        let over_model = |window: &&UsageWindow| {
            (window.scope.as_deref())
                .zip(model)
                .is_some_and(|(scope, model)| scope_matches_model(scope, model))
        };
        let scoped: Vec<&UsageWindow> = self.deciding().filter(over_model).collect();
        if self.provider == "antigravity" && !scoped.is_empty() {
            return scoped;
        }
        self.deciding()
            .filter(|window| window.scope.is_none() || over_model(window))
            .collect()
    }

    /// `governing`, or every window when `model` is unknown.
    fn relevant(&self, model: Option<&str>) -> Vec<&UsageWindow> {
        match model.is_some_and(|model| !model.trim().is_empty()) {
            true => self.governing(model),
            false => self.deciding().collect(),
        }
    }

    /// Whether every window relevant to `model` still has headroom (< 100%).
    pub fn has_room(&self, model: Option<&str>, now_ms: u64) -> bool {
        let windows = self.relevant(model);
        !windows.is_empty() && windows.iter().all(|window| window.used_at(now_ms) < 100.0)
    }

    /// Highest percent used across the windows relevant to `model`.
    pub fn nearest_used(&self, model: Option<&str>, now_ms: u64) -> Option<f64> {
        (self.relevant(model).into_iter())
            .map(|window| window.used_at(now_ms))
            .reduce(f64::max)
    }

    /// Whether this reading reports an inactive subscription or blocked account rather than active quota.
    pub fn is_subscription_inactive(&self) -> bool {
        self.windows.is_empty()
            && matches!(
                self.unavailable_reason.as_deref(),
                Some(
                    SUBSCRIPTION_PAST_DUE
                        | SUBSCRIPTION_EXPIRED
                        | ACCOUNT_NEEDS_VERIFICATION
                        | LICENSE_REQUIRED
                )
            )
    }

    /// Whether this reading is for a Free-tier subscription account with no paid plan
    /// (such as ChatGPT Free on Codex).
    pub fn is_unpaid_free_plan(&self) -> bool {
        let plan = self
            .plan
            .as_deref()
            .map(str::trim)
            .filter(|plan| !plan.is_empty())
            .or_else(|| {
                self.tier
                    .as_deref()
                    .map(str::trim)
                    .filter(|tier| !tier.is_empty())
            });
        is_unpaid_free_plan_tier(&self.provider, plan)
    }

    /// Whether every deciding window in this reading has already passed its reset time.
    pub fn all_deciding_past_reset(&self, now_ms: u64) -> bool {
        let mut deciding = self.deciding().peekable();
        deciding.peek().is_some() && deciding.all(|window| window.is_past_reset(now_ms))
    }

    /// When the account can be used again, in Unix milliseconds: once each
    /// window it has used up resets. `None` when none reads used up, or one
    /// that does never says when it resets.
    pub fn resets_at(&self) -> Option<u64> {
        let full = self
            .deciding()
            .filter(|window| window.used_percent >= 100.0);
        full.map(|window| window.resets_at.as_ref()?.unix_ms())
            .collect::<Option<Vec<u64>>>()?
            .into_iter()
            .max()
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    fn label(provider: &str, status: AccountStatus) -> String {
        profile(provider).shown_name(Some(&status))
    }

    fn profile(provider: &str) -> Profile {
        Profile {
            id: "p".into(),
            name: String::new(),
            provider: provider.into(),
            accent: String::new(),
            executable_path: None,
            config_path: None,
            environment_keys: Vec::new(),
        }
    }

    fn account(name: Option<&str>, email: Option<&str>, plan: Option<&str>) -> AccountStatus {
        AccountStatus {
            signed_in: true,
            name: name.map(str::to_owned),
            email: email.map(str::to_owned),
            plan: plan.map(str::to_owned),
            ..AccountStatus::default()
        }
    }

    #[test]
    fn an_account_goes_by_its_advertised_name_and_hidden_email() {
        let mail = Some("someone@example.com");
        for (provider, name, plan, shown) in [
            (
                "claude",
                Some("Sam"),
                Some("max"),
                "Sam · som…e@example.com",
            ),
            (
                "codex",
                Some("Acme"),
                Some("team"),
                "Acme · som…e@example.com",
            ),
            ("codex", None, Some("pro"), "som…e@example.com"),
            ("grok", Some("Sam"), None, "Sam · som…e@example.com"),
            ("antigravity", None, None, "som…e@example.com"),
            (
                "antigravity",
                Some("Antigravity"),
                None,
                "som…e@example.com",
            ),
            ("opencode", None, None, "som…e@example.com"),
        ] {
            assert_eq!(label(provider, account(name, mail, plan)), shown);
        }
        assert_eq!(label("codex", account(None, None, Some("pro"))), "Pro");
        assert_eq!(label("opencode", account(None, None, None)), "OpenCode");
        assert_eq!(profile("grok").shown_name(None), "Grok");
    }

    #[test]
    fn an_email_given_as_a_name_is_never_shown_whole() {
        for provider in ["claude", "codex", "antigravity", "opencode", "grok"] {
            let given = label(provider, account(Some("someone@example.com"), None, None));
            assert_eq!(given, "som…e@example.com");
        }
        let status = AccountStatus {
            organization: Some("someone@example.com's Organization".into()),
            ..account(None, None, None)
        };
        assert_eq!(status.organization_name(), None);
        assert_eq!(label("claude", status), "Claude");
    }

    #[test]
    fn a_short_name_still_tells_two_accounts_apart() {
        let who = |name, email| profile("claude").identity(Some(&account(name, email, None)));
        let one = who(Some("Sam"), Some("someone@example.com"));
        let two = who(Some("Sam"), Some("another@example.com"));
        let other = who(Some("Kim"), Some("kimberly@example.com"));
        assert_eq!(one.short([&other]), "Sam");
        assert_eq!(one.short([&two, &other]), "som…e@example.com");
        let hidden =
            profile("antigravity").identity(Some(&account(None, one.email.as_deref(), None)));
        assert_eq!(hidden.short([]), "som…e@example.com");
    }

    #[test]
    fn composite_scope_matching_does_not_overmatch_hyphenated_model_scopes() {
        assert!(scope_matches_model("Claude and GPT", "claude-opus-5-5"));
        assert!(scope_matches_model("Claude and GPT", "gpt-5"));
        assert!(!scope_matches_model("Claude and GPT", "gemini-4-neon"));
        assert!(scope_matches_model(
            "GPT-5.3-Codex-Spark",
            "gpt-5.3-codex-spark"
        ));
        assert!(!scope_matches_model("GPT-5.3-Codex-Spark", "gpt-5.4"));
    }
}
