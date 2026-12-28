//! Folded Workstream v2 projection (Decision #1010): universal work states,
//! quiet-radar counts, chronological baton history, and external-blocker metadata.
//!
//! Only the trust gate (`Internal` vs `Production`) is structural; groups, stages,
//! and external blocker sources stay free-form org-defined strings (Rule #134).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const MS_PER_DAY: u64 = 24 * 60 * 60 * 1000;
pub const WORKING_STATE_SCHEMA_VERSION: u32 = 1;
pub const MAX_WORKING_STATE_BYTES: usize = 4096;
pub const MAX_WORKING_STATE_BELIEFS: usize = 12;
pub const MAX_WORKING_STATE_BELIEF_CHARS: usize = 160;

/// Whether a Work is finite (aims for Done) or standing (continuous, never Done).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkLifecycle {
    #[default]
    Finite,
    Standing,
}

impl WorkLifecycle {
    pub const fn is_standing(&self) -> bool {
        matches!(self, WorkLifecycle::Standing)
    }

    pub const fn is_finite(&self) -> bool {
        matches!(self, WorkLifecycle::Finite)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            WorkLifecycle::Finite => "finite",
            WorkLifecycle::Standing => "standing",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_lowercase().as_str() {
            "finite" => Ok(WorkLifecycle::Finite),
            "standing" => Ok(WorkLifecycle::Standing),
            _ => Err("lifecycle must be finite or standing".into()),
        }
    }
}

/// Outcome of a single execution run on a Standing Work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Running,
    AutoHandled,
    Escalated,
    Steered,
    Promoted,
    Failed,
}

/// Filter for querying the sidecar run ledger of a Standing Work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkRunFilter {
    #[default]
    All,
    Escalated,
    AutoHandled,
    Failed,
    Promoted,
}

/// Hot-path rollup persisted directly on a Standing Work card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandingSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_outcome: Option<RunOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_by: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub runs_30d: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub auto_handled_30d: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_seat: Option<String>,
}

/// One append-only run entry stored in the sidecar `runs/<project_hash>/<work_id>.jsonl` ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRun {
    pub run_id: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_label: Option<String>,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    pub outcome: RunOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_reason: Option<String>,
}

/// One concise domain-agnostic belief kept in a Work's persistent working state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateItem {
    pub key: String,
    pub summary: String,
    #[serde(default)]
    pub updated_at: u64,
}

/// One open commitment tracked across runs or session rotations on a Work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitmentItem {
    pub id: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// A temporarily or permanently suppressed key to prevent repeated noise across runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuppressedEntry {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    #[serde(default)]
    pub updated_at: u64,
}

/// Bounded structured checkpoint persisted per Work at `working/<project_stem>/<work_id>.json`.
/// Survives months of session rotations, host failovers, and restarts without prompt bloat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWorkingState {
    #[serde(default = "default_working_state_schema_version")]
    pub schema_version: u32,
    pub work_id: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub lease_epoch: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub watermarks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_beliefs: Vec<StateItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_commitments: Vec<CommitmentItem>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suppressed_keys: BTreeMap<String, SuppressedEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_focus: Option<String>,
}

impl WorkWorkingState {
    pub fn empty(work_id: u64, lease_epoch: u64, now: u64) -> Self {
        Self {
            schema_version: WORKING_STATE_SCHEMA_VERSION,
            work_id,
            updated_at: now,
            lease_epoch,
            watermarks: BTreeMap::new(),
            active_beliefs: Vec::new(),
            open_commitments: Vec::new(),
            suppressed_keys: BTreeMap::new(),
            next_focus: None,
        }
    }
}

fn default_working_state_schema_version() -> u32 {
    WORKING_STATE_SCHEMA_VERSION
}

/// Incremental update merged into a Work's persisted [`WorkWorkingState`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingStatePatch {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set_watermarks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert_beliefs: Vec<StateItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_belief_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert_commitments: Vec<CommitmentItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolve_commitment_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suppress_keys: BTreeMap<String, SuppressedEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsuppress_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_focus: Option<Option<String>>,
}

fn is_zero_u32(count: &u32) -> bool {
    *count == 0
}

/// Universal work states for the Zero-Click Work Triage & Quiet Radar UI. `Watching` and
/// `Paused` are the calm rest states of a Standing Work between runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkState {
    NeedsYou,
    Running,
    BlockedExternal,
    WithOthers,
    Watching,
    Paused,
    Done,
}

impl WorkState {
    /// Display priority: items waiting on you or an external blocker surface first.
    pub const fn sort_rank(self) -> u8 {
        match self {
            WorkState::NeedsYou => 0,
            WorkState::BlockedExternal => 1,
            WorkState::Running => 2,
            WorkState::WithOthers => 3,
            WorkState::Watching => 4,
            WorkState::Paused => 5,
            WorkState::Done => 6,
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(
            self,
            WorkState::Done | WorkState::Watching | WorkState::Paused
        )
    }

    pub const fn is_done(self) -> bool {
        matches!(self, WorkState::Done)
    }

    /// Clean single-label state text for Work lists (Decision #1032).
    pub const fn clean_label(self) -> &'static str {
        match self {
            WorkState::NeedsYou => "Needs you",
            WorkState::Running => "Running",
            WorkState::BlockedExternal => "Blocked",
            WorkState::WithOthers => "Waiting",
            WorkState::Watching => "Watching",
            WorkState::Paused => "Paused",
            WorkState::Done => "Done",
        }
    }
}

/// Structural trust gate for a piece of work (Decision #998, Rule #134).
/// Stages, environments, and groups are never encoded here; they stay optional free-form strings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkTrustTier {
    #[default]
    Internal,
    Production,
}

impl WorkTrustTier {
    pub const fn is_production(self) -> bool {
        matches!(self, WorkTrustTier::Production)
    }
}

/// Returns true when `state` is `Done` and `updated_at` falls within the rolling last 24 hours
/// of `now_ms`, avoiding a UTC-midnight cliff for non-UTC timezones.
pub const fn is_done_today(state: WorkState, updated_at: u64, now_ms: u64) -> bool {
    matches!(state, WorkState::Done)
        && updated_at > 0
        && now_ms > 0
        && now_ms.saturating_sub(updated_at) < MS_PER_DAY
}

/// One-line Quiet Radar summary counts across all five universal work states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietRadarCounts {
    #[serde(default)]
    pub needs_you: u32,
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub blocked_external: u32,
    #[serde(default)]
    pub with_others: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub watching: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub paused: u32,
    #[serde(default)]
    pub done_today: u32,
}

impl QuietRadarCounts {
    pub fn from_items(items: &[WorkStreamItem]) -> Self {
        let mut counts = Self::default();
        for item in items {
            match item.state {
                WorkState::NeedsYou => counts.needs_you = counts.needs_you.saturating_add(1),
                WorkState::Running => counts.running = counts.running.saturating_add(1),
                WorkState::BlockedExternal => {
                    counts.blocked_external = counts.blocked_external.saturating_add(1)
                }
                WorkState::WithOthers => counts.with_others = counts.with_others.saturating_add(1),
                WorkState::Watching => counts.watching = counts.watching.saturating_add(1),
                WorkState::Paused => counts.paused = counts.paused.saturating_add(1),
                WorkState::Done => {
                    if item.done_today {
                        counts.done_today = counts.done_today.saturating_add(1);
                    }
                }
            }
        }
        counts
    }

    pub const fn total_active(&self) -> u32 {
        self.needs_you
            .saturating_add(self.running)
            .saturating_add(self.blocked_external)
            .saturating_add(self.with_others)
    }
}

/// Typed reason/transition for a baton hop on a work item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatonHopKind {
    Started,
    HandedOff,
    ReturnedForRework,
    Escalated,
    Approved,
    TookOver,
}

impl BatonHopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            BatonHopKind::Started => "started",
            BatonHopKind::HandedOff => "handed_off",
            BatonHopKind::ReturnedForRework => "returned_for_rework",
            BatonHopKind::Escalated => "escalated",
            BatonHopKind::Approved => "approved",
            BatonHopKind::TookOver => "took_over",
        }
    }
}

/// One step in the chronological history of who started, held, or handed off a work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatonHop {
    pub actor: String,
    /// Whether the actor is an agent, which surfaces fold into one "Agents".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    /// The actor's own agent that did it, by bare name, when the actor is a teammate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    pub at: u64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BatonHopKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_group: Option<String>,
}

/// Why a work item is internally paused or waiting inside the workspace (never an external party).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InternalWaitKind {
    /// Previous worker closed and no agent currently owns this work.
    Unassigned,
    /// Waiting on one or more unfinished prerequisite tasks on the same board.
    Dependency,
}

/// Metadata for an internal wait or stall (unassigned task or internal task dependency).
/// Kept distinct from `ExternalBlocker` so UIs never show an `[External]` tag or globe icon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalWait {
    pub kind: InternalWaitKind,
    pub label: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<u64>,
}

/// Who currently holds the baton for a Work item's `With` column (Decision #1031).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkWithKind {
    You,
    Teammate,
    Agents,
    External,
    Work,
    Nobody,
    #[serde(other)]
    Unknown,
}

/// Core-derived Work `With` (baton holder) and canonical icon key (Decision #1031).
/// Derived automatically in core without downloading logos while keeping `STATE` pure
/// state labels (Decision #1032).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWith {
    pub kind: WorkWithKind,
    pub label: String,
    /// Canonical built-in icon/brand key (e.g. `"github"`, `"gmail"`, `"inbox"`, `"stripe"`,
    /// `"slack"`, `"linear"`, `"bolt"`, `"rundeck"`), or `None` when the client should render a
    /// clean monogram circle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
    /// Plain external domain or host (Decision #1031 `{ name, url_or_domain }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// 1-2 character uppercase monogram fallback when no built-in icon matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monogram: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
}

/// Maps an exact hostname or registrable domain suffix to a canonical built-in icon key without
/// loose token splitting (prevents `my-stripe-partner.example` -> `stripe` or `mail.vendor.com`
/// -> `inbox`).
pub fn canonical_external_icon_key_for_domain(domain: &str) -> Option<&'static str> {
    let raw = domain.trim().to_ascii_lowercase();
    let authority = raw
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("wss://")
        .trim_start_matches("ws://")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.contains('@') {
        return None;
    }
    let trimmed = authority
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_start_matches("www.")
        .trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    match trimmed {
        "github.com" => Some("github"),
        "gitlab.com" => Some("gitlab"),
        "bitbucket.org" => Some("bitbucket"),
        "stripe.com" => Some("stripe"),
        "slack.com" => Some("slack"),
        "linear.app" => Some("linear"),
        "atlassian.net" => Some("jira"),
        "atlassian.com" => Some("atlassian"),
        "sentry.io" => Some("sentry"),
        "notion.so" => Some("notion"),
        "vercel.com" => Some("vercel"),
        "cloudflare.com" => Some("cloudflare"),
        "discord.com" => Some("discord"),
        "amazonaws.com" | "aws.amazon.com" => Some("aws"),
        "signoz.io" => Some("signoz"),
        "apple.com" | "appstoreconnect.apple.com" => Some("apple"),
        "play.google.com" => Some("googleplay"),
        "mail.google.com" | "gmail.com" => Some("gmail"),
        "supabase.com" | "supabase.co" => Some("supabase"),
        "posthog.com" => Some("posthog"),
        "datadoghq.com" => Some("datadog"),
        "intercom.io" | "intercom.com" => Some("intercom"),
        "figma.com" => Some("figma"),
        "asana.com" => Some("asana"),
        "hubspot.com" => Some("hubspot"),
        "paypal.com" => Some("paypal"),
        "outlook.com" | "office.com" | "office365.com" | "microsoft.com" => Some("microsoft365"),
        "netlify.com" => Some("netlify"),
        "railway.app" => Some("railway"),
        "workos.com" => Some("workos"),
        "webflow.com" => Some("webflow"),
        "canva.com" => Some("canva"),
        _ => {
            for (suffix, key) in [
                (".github.com", "github"),
                (".gitlab.com", "gitlab"),
                (".bitbucket.org", "bitbucket"),
                (".stripe.com", "stripe"),
                (".slack.com", "slack"),
                (".linear.app", "linear"),
                (".atlassian.net", "jira"),
                (".atlassian.com", "atlassian"),
                (".sentry.io", "sentry"),
                (".notion.so", "notion"),
                (".vercel.com", "vercel"),
                (".cloudflare.com", "cloudflare"),
                (".discord.com", "discord"),
                (".amazonaws.com", "aws"),
                (".signoz.io", "signoz"),
                (".apple.com", "apple"),
                (".supabase.co", "supabase"),
                (".supabase.com", "supabase"),
                (".posthog.com", "posthog"),
                (".datadoghq.com", "datadog"),
                (".intercom.io", "intercom"),
                (".intercom.com", "intercom"),
                (".figma.com", "figma"),
                (".asana.com", "asana"),
                (".hubspot.com", "hubspot"),
                (".paypal.com", "paypal"),
                (".microsoft.com", "microsoft365"),
                (".office.com", "microsoft365"),
                (".outlook.com", "microsoft365"),
                (".netlify.com", "netlify"),
                (".railway.app", "railway"),
                (".workos.com", "workos"),
                (".webflow.com", "webflow"),
                (".canva.com", "canva"),
            ] {
                if trimmed.ends_with(suffix) {
                    return Some(key);
                }
            }
            None
        }
    }
}

/// Maps a domain, brand hint, or connector slug to a canonical built-in icon key without
/// downloading external logos (Decision #1031).
pub fn canonical_external_icon_key(hint_or_domain: &str) -> Option<&'static str> {
    let raw = hint_or_domain.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    let looks_like_url = raw.starts_with("https://") || raw.starts_with("http://");
    let stripped = raw
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim_start_matches("www.")
        .trim_end_matches('.');
    if stripped.is_empty() {
        return None;
    }
    if let Some(key) = canonical_external_icon_key_for_domain(stripped) {
        return Some(key);
    }
    // Hostnames/domains must only match exact or registrable domain suffixes (never loose tokens).
    // Webhook filter paths (e.g. `header.x-linear-event`, `body.event`) are not hostnames.
    let is_webhook_filter_path = stripped.starts_with("header.")
        || stripped.starts_with("body.")
        || stripped.starts_with("query.")
        || stripped.starts_with("payload.");
    if looks_like_url
        || (stripped.contains('.') && !is_webhook_filter_path && !raw.contains(char::is_whitespace))
    {
        return None;
    }
    match stripped {
        "github" => Some("github"),
        "gitlab" => Some("gitlab"),
        "bitbucket" => Some("bitbucket"),
        "forgejo" => Some("forgejo"),
        "gitea" => Some("gitea"),
        "rundeck" => Some("rundeck"),
        "stripe" => Some("stripe"),
        "slack" => Some("slack"),
        "linear" => Some("linear"),
        "jira" => Some("jira"),
        "atlassian" => Some("atlassian"),
        "sentry" => Some("sentry"),
        "notion" => Some("notion"),
        "vercel" => Some("vercel"),
        "cloudflare" => Some("cloudflare"),
        "discord" => Some("discord"),
        "aws" => Some("aws"),
        "signoz" => Some("signoz"),
        "apple" => Some("apple"),
        "google-play" | "googleplay" => Some("googleplay"),
        "gmail" => Some("gmail"),
        "mail" | "email" | "inbox" => Some("inbox"),
        "webhook" | "hook" => Some("bolt"),
        "external_request" | "external-request" | "link" => Some("link"),
        "supabase" => Some("supabase"),
        "posthog" => Some("posthog"),
        "datadog" => Some("datadog"),
        "intercom" => Some("intercom"),
        "figma" => Some("figma"),
        "asana" => Some("asana"),
        "hubspot" => Some("hubspot"),
        "paypal" => Some("paypal"),
        "outlook" | "microsoft365" => Some("microsoft365"),
        "netlify" => Some("netlify"),
        "railway" => Some("railway"),
        "workos" => Some("workos"),
        "webflow" => Some("webflow"),
        "canva" => Some("canva"),
        _ => {
            // Free-text title/hint fallback: match only standalone word tokens (never inside hostnames).
            for word in raw.split_whitespace() {
                let clean =
                    word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
                let word_is_filter = clean.starts_with("header.")
                    || clean.starts_with("body.")
                    || clean.starts_with("query.")
                    || clean.starts_with("payload.");
                if clean.contains('.') && !word_is_filter {
                    if let Some(key) = canonical_external_icon_key_for_domain(clean) {
                        return Some(key);
                    }
                    continue;
                }
                let subtokens = clean.split(|c: char| !c.is_ascii_alphanumeric());
                for part in subtokens {
                    for (token, key) in [
                        ("github", "github"),
                        ("gitlab", "gitlab"),
                        ("bitbucket", "bitbucket"),
                        ("stripe", "stripe"),
                        ("slack", "slack"),
                        ("linear", "linear"),
                        ("jira", "jira"),
                        ("atlassian", "atlassian"),
                        ("sentry", "sentry"),
                        ("notion", "notion"),
                        ("vercel", "vercel"),
                        ("cloudflare", "cloudflare"),
                        ("discord", "discord"),
                        ("signoz", "signoz"),
                        ("rundeck", "rundeck"),
                        ("supabase", "supabase"),
                        ("posthog", "posthog"),
                        ("datadog", "datadog"),
                        ("intercom", "intercom"),
                        ("figma", "figma"),
                        ("asana", "asana"),
                        ("hubspot", "hubspot"),
                        ("paypal", "paypal"),
                        ("netlify", "netlify"),
                        ("railway", "railway"),
                        ("workos", "workos"),
                        ("webflow", "webflow"),
                        ("canva", "canva"),
                    ] {
                        if part == token {
                            return Some(key);
                        }
                    }
                }
            }
            None
        }
    }
}

/// Computes a clean 1-2 character uppercase monogram for external parties without a built-in icon.
pub fn external_monogram(label: &str) -> Option<String> {
    let words: Vec<&str> = label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    match words.as_slice() {
        [] => None,
        [only] => {
            let chars: String = only.chars().take(2).collect();
            (!chars.is_empty()).then(|| chars.to_ascii_uppercase())
        }
        [first, second, ..] => {
            let mut out = String::new();
            if let Some(a) = first.chars().next() {
                out.push(a.to_ascii_uppercase());
            }
            if let Some(b) = second.chars().next() {
                out.push(b.to_ascii_uppercase());
            }
            (!out.is_empty()).then_some(out)
        }
    }
}

/// Metadata for a work item currently waiting on an external party, service, or check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalBlocker {
    pub label: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_check_now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_id: Option<u64>,
    /// Free-form brand/system hint for UI icons (e.g. "github", "inbox", "bolt") — never an enum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
    /// Clean display label for the external waiting party in Work `With` (Decision #1031).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_party: Option<String>,
    /// Plain extracted domain or host for the external waiting party (Decision #1031).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Canonical built-in icon key derived in core without downloading logos (Decision #1031).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
}

impl ExternalBlocker {
    /// Derives the Work `With` baton holder + icon for this external blocker (Decision #1031).
    pub fn resolved_with(&self) -> WorkWith {
        let label = self
            .external_party
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.domain
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| self.label.trim())
            .to_owned();
        let icon_key = self
            .icon_key
            .as_deref()
            .and_then(canonical_external_icon_key)
            .or_else(|| self.domain.as_deref().and_then(canonical_external_icon_key))
            .or_else(|| {
                self.source_hint
                    .as_deref()
                    .and_then(canonical_external_icon_key)
            })
            .map(str::to_owned)
            .or_else(|| {
                self.icon_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase)
            });
        let monogram = if matches!(icon_key.as_deref(), None | Some("inbox" | "bolt" | "link")) {
            external_monogram(&label)
        } else {
            None
        };
        WorkWith {
            kind: WorkWithKind::External,
            label,
            icon_key,
            domain: self.domain.clone(),
            monogram,
            external: true,
        }
    }
}

/// Minimum interval (1 minute) between automated chaser reminders to prevent spamming.
pub const MIN_WAIT_CHASER_SECS: u64 = 60;
/// Hard cap on automated reminders per wait barrier or participant.
pub const MAX_WAIT_CHASER_REMINDERS: u32 = 10;

/// Settlement condition for a multi-party [`WorkWaitBarrier`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitBarrierKind {
    AllOf,
    AnyOf,
    Quorum { required: u32 },
}

impl WaitBarrierKind {
    pub const fn required_count(self, active_total: usize) -> usize {
        if active_total == 0 {
            return 0;
        }
        match self {
            WaitBarrierKind::AllOf => active_total,
            WaitBarrierKind::AnyOf => 1,
            WaitBarrierKind::Quorum { required } => {
                if required == 0 {
                    1
                } else {
                    required as usize
                }
            }
        }
    }

    pub const fn is_satisfied(self, settled: usize, active_total: usize) -> bool {
        if active_total == 0 {
            return true;
        }
        settled >= self.required_count(active_total)
    }

    pub const fn is_impossible(
        self,
        settled: usize,
        still_possible: usize,
        active_total: usize,
    ) -> bool {
        if active_total == 0 || self.is_satisfied(settled, active_total) {
            return false;
        }
        still_possible < self.required_count(active_total)
    }
}

/// Heterogeneous participant kind inside a [`WorkWaitBarrier`].
/// Every participant is addressed by an opaque resolvable ID — never a raw email address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitParticipantKind {
    Member,
    Contact,
    Ask,
    Request,
    Trigger,
}

impl WaitParticipantKind {
    pub const fn prefix(self) -> &'static str {
        match self {
            WaitParticipantKind::Member => "member:",
            WaitParticipantKind::Contact => "contact:",
            WaitParticipantKind::Ask => "ask:",
            WaitParticipantKind::Request => "request:",
            WaitParticipantKind::Trigger => "trigger:",
        }
    }

    pub const fn is_external_by_default(self) -> bool {
        matches!(
            self,
            WaitParticipantKind::Contact
                | WaitParticipantKind::Request
                | WaitParticipantKind::Trigger
        )
    }

    /// Parses and validates an opaque participant reference (`member:<id>`, `contact:<id>`,
    /// `ask:<id>`, `request:<token>`, `trigger:<id>`). Rejects raw email addresses.
    pub fn parse_ref(raw: &str) -> Result<(Self, &str), String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("participant_ref must not be empty".to_owned());
        }
        if trimmed.contains('@') {
            return Err(
                "participant_ref must be an opaque ID (member:/contact:/ask:/request:/trigger:), not a raw email address"
                    .to_owned(),
            );
        }
        for kind in [
            WaitParticipantKind::Member,
            WaitParticipantKind::Contact,
            WaitParticipantKind::Ask,
            WaitParticipantKind::Request,
            WaitParticipantKind::Trigger,
        ] {
            if let Some(rest) = trimmed.strip_prefix(kind.prefix()) {
                let id = rest.trim();
                if id.is_empty() {
                    return Err(format!("participant_ref `{trimmed}` is missing its ID"));
                }
                return Ok((kind, id));
            }
        }
        Err(format!(
            "unsupported participant_ref `{trimmed}`; expected member:<id>, contact:<id>, ask:<id>, request:<token>, or trigger:<id>"
        ))
    }
}

/// Lifecycle state of one participant inside a [`WorkWaitBarrier`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitParticipantStatus {
    #[default]
    Pending,
    Settled,
    Declined,
    Delegated,
    Cancelled,
}

/// Bounded auto-chaser reminder schedule attached to a barrier or participant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitChaserPolicy {
    pub remind_after_secs: u64,
    pub max_reminders: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub reminders_sent: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reminded_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_remind_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_id: Option<u64>,
}

impl WaitChaserPolicy {
    pub fn new(remind_after_secs: u64, max_reminders: u32, now_ms: u64) -> Result<Self, String> {
        if remind_after_secs < MIN_WAIT_CHASER_SECS {
            return Err(format!(
                "remind_after_secs must be at least {MIN_WAIT_CHASER_SECS} seconds"
            ));
        }
        if max_reminders == 0 || max_reminders > MAX_WAIT_CHASER_REMINDERS {
            return Err(format!(
                "max_reminders must be between 1 and {MAX_WAIT_CHASER_REMINDERS}"
            ));
        }
        Ok(Self {
            remind_after_secs,
            max_reminders,
            reminders_sent: 0,
            last_reminded_at: None,
            next_remind_at: Some(now_ms.saturating_add(remind_after_secs.saturating_mul(1000))),
            trigger_id: None,
        })
    }

    pub const fn is_exhausted(&self) -> bool {
        self.reminders_sent >= self.max_reminders
    }

    /// Records a sent reminder if still under `max_reminders`. Returns `false` if already
    /// exhausted so callers never spam past the configured ceiling.
    pub fn record_sent(&mut self, now_ms: u64) -> bool {
        if self.is_exhausted() {
            self.next_remind_at = None;
            return false;
        }
        self.reminders_sent = self.reminders_sent.saturating_add(1);
        self.last_reminded_at = Some(now_ms);
        self.next_remind_at = (!self.is_exhausted())
            .then(|| now_ms.saturating_add(self.remind_after_secs.saturating_mul(1000)));
        true
    }

    /// Resets reminder counters when a waiter is delegated to a new stakeholder.
    pub fn reset_for_delegation(&mut self, now_ms: u64) -> Option<u64> {
        let old_trigger = self.trigger_id.take();
        self.reminders_sent = 0;
        self.last_reminded_at = None;
        self.next_remind_at =
            Some(now_ms.saturating_add(self.remind_after_secs.saturating_mul(1000)));
        old_trigger
    }
}

/// Audit record appended whenever a participant slot is atomically delegated to another stakeholder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitDelegationRecord {
    pub from_ref: String,
    pub from_label: String,
    pub to_ref: String,
    pub to_label: String,
    pub delegated_by: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One internal or external stakeholder/signal participating in a [`WorkWaitBarrier`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitParticipant {
    pub participant_ref: String,
    pub kind: WaitParticipantKind,
    pub display_label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    #[serde(default)]
    pub status: WaitParticipantStatus,
    pub added_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaser: Option<WaitChaserPolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delegation_history: Vec<WaitDelegationRecord>,
}

/// Structured multi-party wait barrier (`AllOf`, `AnyOf`, `Quorum(n)`) attached to a Work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitBarrier {
    pub id: String,
    pub label: String,
    pub kind: WaitBarrierKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<WorkWaitParticipant>,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaser: Option<WaitChaserPolicy>,
}

impl WorkWaitBarrier {
    pub fn total_count(&self) -> usize {
        self.participants
            .iter()
            .filter(|p| p.status != WaitParticipantStatus::Delegated)
            .count()
    }

    pub fn settled_count(&self) -> usize {
        self.participants
            .iter()
            .filter(|p| p.status == WaitParticipantStatus::Settled)
            .count()
    }

    pub fn pending_count(&self) -> usize {
        self.participants
            .iter()
            .filter(|p| p.status == WaitParticipantStatus::Pending)
            .count()
    }

    pub fn pending_participants(&self) -> impl Iterator<Item = &WorkWaitParticipant> {
        self.participants
            .iter()
            .filter(|p| p.status == WaitParticipantStatus::Pending)
    }

    pub fn is_settled(&self) -> bool {
        self.settled_at.is_some()
            || self
                .kind
                .is_satisfied(self.settled_count(), self.total_count())
    }

    pub fn is_impossible(&self) -> bool {
        let settled = self.settled_count();
        let still_possible = settled.saturating_add(self.pending_count());
        self.settled_at.is_none()
            && self
                .kind
                .is_impossible(settled, still_possible, self.total_count())
    }

    pub fn has_external_pending(&self) -> bool {
        self.pending_participants().any(|p| p.external)
    }

    pub fn progress_summary(&self) -> String {
        let total = self.total_count();
        let settled = self.settled_count();
        let required = self.kind.required_count(total);
        let label = self.label.trim();
        if self.is_settled() {
            return if label.is_empty() {
                format!("{settled}/{required} settled")
            } else {
                format!("{label} ({settled}/{required} settled)")
            };
        }
        if self.is_impossible() {
            return if label.is_empty() {
                format!("Wait barrier blocked ({settled}/{required} reached)")
            } else {
                format!("{label} blocked ({settled}/{required} reached)")
            };
        }
        let pending_labels: Vec<&str> = self
            .pending_participants()
            .map(|p| p.display_label.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let waiting_on = match pending_labels.as_slice() {
            [] => String::new(),
            [one] => format!(" · waiting on {one}"),
            [first, second] => format!(" · waiting on {first}, {second}"),
            [first, rest @ ..] => format!(" · waiting on {first} +{} more", rest.len()),
        };
        let progress = match self.kind {
            WaitBarrierKind::AllOf => format!("{settled}/{total}"),
            WaitBarrierKind::AnyOf => format!("{settled}/1 of {total}"),
            WaitBarrierKind::Quorum { .. } => format!("{settled}/{required} quorum"),
        };
        if label.is_empty() {
            format!("{progress}{waiting_on}")
        } else {
            format!("{label} ({progress}){waiting_on}")
        }
    }
}

/// One inline 1-tap action shown on a `NeedsYou` memo without opening another pane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkQuickAction {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One playbook rule a Work follows: its own, or inherited from a Work above it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRule {
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherited: bool,
}

/// Identifies the host currently executing a Work item (personal host or Org Shed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkExecutionHost {
    pub host_id: String,
    pub host_name: String,
    #[serde(default)]
    pub is_shed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
}

/// One folded work item in the Workstream v2 projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStreamItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    pub title: String,
    pub state: WorkState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done_today: bool,
    pub one_line_summary: String,
    /// Optional longer summary/context for the detail view (e.g. scrubbed teammate task details).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// Optional openable external link (e.g. PR or ticket URL) for items without a local source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Whether `owner` is an agent (folded into "Agents" in UI) rather than a human teammate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_agent: bool,
    /// The owner's own agent that holds it, by bare name, when the owner is a teammate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_through: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<String>,
    /// Whether the requester is an agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requester_agent: bool,
    #[serde(default)]
    pub trust_tier: WorkTrustTier,
    /// Optional org-defined free-form group label (never a hardcoded enum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Optional org-defined free-form stage label (never a hardcoded enum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
    /// All open ask / call IDs linked to this Work (when more than one is active).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_ask_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quick_actions: Vec<WorkQuickAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<crate::proof::GradeReceiptSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_blocker: Option<ExternalBlocker>,
    /// All active external blockers / wait triggers on this Work (lifting the 1-blocker cap).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_blockers: Vec<ExternalBlocker>,
    /// Structured multi-party wait barriers (`AllOf`, `AnyOf`, `Quorum`) across internal + external participants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wait_barriers: Vec<WorkWaitBarrier>,
    /// Structured reason when waiting/stalled on an internal condition (unassigned or board dep).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_wait: Option<InternalWait>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baton_history: Vec<BatonHop>,
    #[serde(default, skip_serializing_if = "WorkLifecycle::is_finite")]
    pub lifecycle: WorkLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<StandingSummary>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub trigger_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rule_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub suggested_rule_count: u32,
    /// Triggers bound to this Work, soonest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<crate::chat::ChatTrigger>,
    /// Playbook rules in force on this Work, its own first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<WorkRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_host: Option<WorkExecutionHost>,
    /// Core-derived baton holder + canonical icon for Work `With` (Decision #1031).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<WorkWith>,
    pub updated_at: u64,
    pub created_at: u64,
}

impl WorkStreamItem {
    pub const fn is_done_today(&self) -> bool {
        self.done_today && self.state.is_done()
    }

    pub fn can_check_external(&self) -> bool {
        matches!(
            self.state,
            WorkState::BlockedExternal | WorkState::WithOthers
        ) && (self
            .external_blocker
            .as_ref()
            .is_some_and(|blocker| blocker.can_check_now)
            || self
                .external_blockers
                .iter()
                .any(|blocker| blocker.can_check_now))
    }

    /// Derives the Work `With` baton holder + icon from live item state (Decision #1031),
    /// keeping `state.clean_label()` strictly clean (Decision #1032).
    pub fn derived_with(&self) -> Option<WorkWith> {
        match self.state {
            WorkState::Done => return None,
            WorkState::NeedsYou => {
                return Some(WorkWith {
                    kind: WorkWithKind::You,
                    label: "You".to_owned(),
                    icon_key: None,
                    domain: None,
                    monogram: None,
                    external: false,
                });
            }
            _ => {}
        }
        if let Some(wait) = self.internal_wait.as_ref() {
            return Some(match wait.kind {
                InternalWaitKind::Unassigned => WorkWith {
                    kind: WorkWithKind::Nobody,
                    label: "Unassigned".to_owned(),
                    icon_key: None,
                    domain: None,
                    monogram: None,
                    external: false,
                },
                InternalWaitKind::Dependency => WorkWith {
                    kind: WorkWithKind::Work,
                    label: wait.label.clone(),
                    icon_key: Some("link".to_owned()),
                    domain: None,
                    monogram: None,
                    external: false,
                },
            });
        }
        if let Some(blocker) = self.external_blocker.as_ref() {
            return Some(blocker.resolved_with());
        }
        if let Some(owner) = self
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if self.owner_agent {
                return Some(WorkWith {
                    kind: WorkWithKind::Agents,
                    label: "Agents".to_owned(),
                    icon_key: Some("agent".to_owned()),
                    domain: None,
                    monogram: None,
                    external: false,
                });
            }
            if owner.eq_ignore_ascii_case("you") {
                return Some(WorkWith {
                    kind: WorkWithKind::You,
                    label: "You".to_owned(),
                    icon_key: None,
                    domain: None,
                    monogram: None,
                    external: false,
                });
            }
            return Some(WorkWith {
                kind: WorkWithKind::Teammate,
                label: owner.to_owned(),
                icon_key: None,
                domain: None,
                monogram: external_monogram(owner),
                external: false,
            });
        }
        if self.owner_agent {
            return Some(WorkWith {
                kind: WorkWithKind::Agents,
                label: "Agents".to_owned(),
                icon_key: Some("agent".to_owned()),
                domain: None,
                monogram: None,
                external: false,
            });
        }
        None
    }
}

/// Complete folded Workstream v2 view for a project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStreamView {
    pub project: String,
    pub counts: QuietRadarCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<WorkStreamItem>,
    #[serde(default)]
    pub computed_at: u64,
}

impl WorkStreamView {
    pub fn from_items(project: String, mut items: Vec<WorkStreamItem>, computed_at: u64) -> Self {
        items.sort_by(|left, right| {
            left.state
                .sort_rank()
                .cmp(&right.state.sort_rank())
                .then_with(|| Reverse(left.updated_at).cmp(&Reverse(right.updated_at)))
                .then_with(|| left.id.cmp(&right.id))
        });
        let counts = QuietRadarCounts::from_items(&items);
        Self {
            project,
            counts,
            items,
            computed_at,
        }
    }

    pub fn items_in(&self, state: WorkState) -> impl Iterator<Item = &WorkStreamItem> {
        self.items.iter().filter(move |item| item.state == state)
    }

    pub fn needs_you(&self) -> impl Iterator<Item = &WorkStreamItem> {
        self.items_in(WorkState::NeedsYou)
    }

    pub fn find(&self, id: &str) -> Option<&WorkStreamItem> {
        self.items.iter().find(|item| item.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_state_clean_labels_match_decision_1032() {
        assert_eq!(WorkState::NeedsYou.clean_label(), "Needs you");
        assert_eq!(WorkState::Running.clean_label(), "Running");
        assert_eq!(WorkState::BlockedExternal.clean_label(), "Blocked");
        assert_eq!(WorkState::WithOthers.clean_label(), "Waiting");
        assert_eq!(WorkState::Watching.clean_label(), "Watching");
        assert_eq!(WorkState::Paused.clean_label(), "Paused");
        assert_eq!(WorkState::Done.clean_label(), "Done");
    }

    #[test]
    fn v18_work_stream_item_deserializes_without_execution_host_and_omits_none() {
        let v18 = serde_json::json!({
            "id": "#42",
            "title": "Vendor contract redline",
            "state": "needsYou",
            "oneLineSummary": "Approve revised payment terms",
            "updatedAt": 1700000000000u64,
            "createdAt": 1699999000000u64
        });
        let item: WorkStreamItem = serde_json::from_value(v18).unwrap();
        assert_eq!(item.id, "#42");
        assert_eq!(item.state, WorkState::NeedsYou);
        assert_eq!(item.execution_host, None);
        assert_eq!(item.details, None);
        assert_eq!(item.external_url, None);

        let encoded = serde_json::to_string(&item).unwrap();
        assert!(!encoded.contains("\"executionHost\""));
        assert!(!encoded.contains("\"details\""));
        assert!(!encoded.contains("\"externalUrl\""));
        assert!(!encoded.contains("\"grade\""));
        assert!(!encoded.contains("\"linkedAskIds\""));
        assert!(!encoded.contains("\"externalBlockers\""));
        assert!(!encoded.contains("\"waitBarriers\""));

        let mut with_host = item;
        with_host.execution_host = Some(WorkExecutionHost {
            host_id: "shed-1".to_owned(),
            host_name: "VPC Shed".to_owned(),
            is_shed: true,
            org_name: Some("Acme".to_owned()),
        });
        with_host.grade = Some(crate::proof::GradeReceiptSummary {
            id: 3,
            grader_model: "gemini-4-neon".to_owned(),
            verdict: crate::proof::GradeVerdict::Pass,
            confidence_pct: 96,
            passed_criteria: 4,
            failed_criteria: 0,
            blocker_count: 0,
            ran_at: 1_700_000_000_123,
        });
        let round_tripped: WorkStreamItem =
            serde_json::from_str(&serde_json::to_string(&with_host).unwrap()).unwrap();
        assert_eq!(round_tripped.execution_host, with_host.execution_host);
        assert_eq!(round_tripped.grade, with_host.grade);
        assert_eq!(round_tripped.with, None);
        assert!(!serde_json::to_string(&round_tripped)
            .unwrap()
            .contains("\"with\""));
    }

    #[test]
    fn external_blocker_and_work_with_derive_canonical_icons_without_logo_downloads() {
        let legacy_blocker: ExternalBlocker = serde_json::from_value(serde_json::json!({
            "label": "Waiting on reply from stripe.com",
            "since": 1700000000000u64,
            "canCheckNow": true,
            "sourceHint": "stripe.com"
        }))
        .unwrap();
        assert_eq!(legacy_blocker.external_party, None);
        assert_eq!(legacy_blocker.domain, None);
        assert_eq!(legacy_blocker.icon_key, None);
        let derived = legacy_blocker.resolved_with();
        assert_eq!(derived.kind, WorkWithKind::External);
        assert_eq!(derived.icon_key.as_deref(), Some("stripe"));

        let explicit_blocker = ExternalBlocker {
            label: "Waiting on reply from Acme".to_owned(),
            since: 1_700_000_000_000,
            can_check_now: true,
            next_check_at: None,
            last_checked_at: None,
            trigger_id: Some(9),
            source_hint: Some("inbox".to_owned()),
            external_party: Some("Acme Corp".to_owned()),
            domain: Some("acme.example".to_owned()),
            icon_key: Some("inbox".to_owned()),
        };
        let resolved = explicit_blocker.resolved_with();
        assert_eq!(resolved.kind, WorkWithKind::External);
        assert_eq!(resolved.label, "Acme Corp");
        assert_eq!(resolved.icon_key.as_deref(), Some("inbox"));
        assert_eq!(resolved.monogram.as_deref(), Some("AC"));
        assert_eq!(resolved.domain.as_deref(), Some("acme.example"));

        assert_eq!(
            canonical_external_icon_key("hooks.stripe.com"),
            Some("stripe")
        );
        assert_eq!(
            canonical_external_icon_key("header.x-linear-event"),
            Some("linear")
        );
        assert_eq!(
            canonical_external_icon_key("mail.google.com"),
            Some("gmail")
        );
        assert_eq!(canonical_external_icon_key("unknown-vendor.example"), None);
        // P2 #9: Hostnames must match exact/registrable suffix only (never loose substring tokens).
        assert_eq!(
            canonical_external_icon_key("my-stripe-partner.example"),
            None
        );
        assert_eq!(
            canonical_external_icon_key_for_domain("my-stripe-partner.example"),
            None
        );
        assert_eq!(canonical_external_icon_key("mail.vendor.com"), None);
        assert_eq!(
            canonical_external_icon_key_for_domain("mail.vendor.com"),
            None
        );
        assert_eq!(
            canonical_external_icon_key_for_domain("api.stripe.com"),
            Some("stripe")
        );
        assert_eq!(
            canonical_external_icon_key("Stripe payment webhook"),
            Some("stripe")
        );
        // P2-5: Reject `@` userinfo spoofing in URLs/domains.
        assert_eq!(
            canonical_external_icon_key_for_domain("https://evil.com@sub.stripe.com"),
            None
        );
        assert_eq!(
            canonical_external_icon_key("https://evil.com@sub.stripe.com"),
            None
        );
        assert_eq!(
            canonical_external_icon_key_for_domain("evil.com@stripe.com"),
            None
        );
        // P2: Reject leading or repeated dots in hostnames.
        assert_eq!(canonical_external_icon_key_for_domain(".stripe.com"), None);
        assert_eq!(canonical_external_icon_key_for_domain("..stripe.com"), None);
        assert_eq!(
            canonical_external_icon_key_for_domain("sub..stripe.com"),
            None
        );
    }
}
