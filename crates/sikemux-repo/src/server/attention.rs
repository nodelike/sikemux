use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::activity_log::{ActivityLog, AttentionMetric};
use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::attention::{
    AttentionLane, AttentionPolicy, AttentionSnapshot, AttentionWeekStats, InboundFirewallSummary,
    OutboundBudgetSummary,
};
use sikemux_view::calls::PersonCall;
use sikemux_view::proof::ProofState;

const FILE: &str = "attention-kernel.json";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const WEEK_MS: u64 = 7 * DAY_MS;
const MAX_EVENTS_KEPT: usize = 2000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(default)]
    policy: AttentionPolicy,
    #[serde(default)]
    folded_events: Vec<u64>,
    #[serde(default)]
    flushed_through: u64,
    #[serde(default)]
    dismissed_graduations: BTreeSet<String>,
    #[serde(default)]
    graduated_ids: BTreeSet<String>,
}

#[derive(Default)]
struct LiveCounters {
    outside_throttled: Vec<u64>,
    pings_suppressed: Vec<u64>,
    quiet_held_calls: HashSet<String>,
}

pub struct AttentionKernel {
    path: Option<PathBuf>,
    state: Mutex<Stored>,
    counters: Mutex<LiveCounters>,
    activity: Arc<ActivityLog>,
}

impl AttentionKernel {
    pub fn new(data_dir: Option<&Path>, activity: Arc<ActivityLog>) -> Self {
        let path = data_dir.map(|dir| dir.join(FILE));
        let stored: Stored = path
            .as_deref()
            .and_then(|path| {
                sikemux_process::files::read_or_set_aside(path, |bytes| {
                    sikemux_base::json::from_slice(bytes)
                })
            })
            .unwrap_or_default();
        Self {
            path,
            state: Mutex::new(stored),
            counters: Mutex::default(),
            activity,
        }
    }

    fn save(&self, stored: &Stored) {
        let Some(path) = &self.path else {
            return;
        };
        if let Ok(bytes) = sikemux_base::json::to_vec_pretty(stored) {
            if let Err(error) = sikemux_process::files::write_atomic(path, &bytes, true) {
                eprintln!("sikemux core: could not save attention kernel: {error}");
            }
        }
    }

    fn prune(stored: &mut Stored, now: u64) {
        let cutoff = now.saturating_sub(WEEK_MS);
        stored.folded_events.retain(|&at| at >= cutoff);
        if stored.folded_events.len() > MAX_EVENTS_KEPT {
            let extra = stored.folded_events.len() - MAX_EVENTS_KEPT;
            stored.folded_events.drain(..extra);
        }
    }

    pub fn policy(&self) -> AttentionPolicy {
        self.state.locked().policy.clone()
    }

    pub fn set_policy(&self, mut policy: AttentionPolicy) -> AttentionPolicy {
        policy.quiet_hours_start_min %= 1440;
        policy.quiet_hours_end_min %= 1440;
        for window in &mut policy.deck_windows_min {
            *window %= 1440;
        }
        policy.deck_windows_min.sort_unstable();
        policy.deck_windows_min.dedup();
        if policy.daily_taste_cap == 0 {
            policy.daily_taste_cap = 1;
        }
        policy.auto_graduate_min_match_pct = policy.auto_graduate_min_match_pct.clamp(50, 100);
        if policy.auto_graduate_min_picks == 0 {
            policy.auto_graduate_min_picks = 1;
        }
        if policy.outside_max_concurrent == 0 {
            policy.outside_max_concurrent = 1;
        }
        let mut stored = self.state.locked();
        stored.policy = policy.clone();
        self.save(&stored);
        policy
    }

    pub fn is_quiet_at(&self, now_ms: u64) -> bool {
        is_quiet(&self.state.locked().policy, now_ms)
    }

    pub fn flushed_through(&self) -> u64 {
        self.state.locked().flushed_through
    }

    pub fn flush_deck_through(&self, now_ms: u64) {
        let mut stored = self.state.locked();
        if now_ms > stored.flushed_through {
            stored.flushed_through = now_ms;
            self.save(&stored);
        }
    }

    pub fn note_auto_folded(&self, now_ms: u64) {
        let mut stored = self.state.locked();
        stored.folded_events.push(now_ms);
        Self::prune(&mut stored, now_ms);
        self.save(&stored);
        self.activity.attention_event(AttentionMetric::AutoFolded);
    }

    pub fn note_if_batched(&self, call: &PersonCall, taste_today: u32, now_ms: u64) {
        let (lane, release_at) = self.classify_call(call, taste_today, now_ms);
        if lane == AttentionLane::DecisionDeck && release_at.is_some() {
            self.activity.attention_event(AttentionMetric::Batched);
        }
    }

    pub fn note_quiet_hours_held(&self, call_id: Option<&str>) {
        if let Some(id) = call_id {
            let mut counters = self.counters.locked();
            if counters.quiet_held_calls.len() >= 1024 {
                counters.quiet_held_calls.clear();
            }
            if !counters.quiet_held_calls.insert(id.to_owned()) {
                return;
            }
        }
        self.activity
            .attention_event(AttentionMetric::QuietHoursHeld);
    }

    pub fn outbound_summary(&self) -> OutboundBudgetSummary {
        let stored = self.state.locked();
        OutboundBudgetSummary {
            rules: stored.policy.outbound_rules.clone(),
            sends_24h: 0,
            held_count: 0,
            bundled_count: 0,
            held: Vec::new(),
            bundled: Vec::new(),
        }
    }

    pub fn is_graduation_excluded(&self, id: &str) -> bool {
        let stored = self.state.locked();
        stored.dismissed_graduations.contains(id) || stored.graduated_ids.contains(id)
    }

    pub fn mark_graduated(&self, id: &str) {
        let mut stored = self.state.locked();
        if stored.graduated_ids.insert(id.to_owned()) {
            self.save(&stored);
        }
    }

    pub fn dismiss_graduation(&self, id: &str) {
        let mut stored = self.state.locked();
        if stored.dismissed_graduations.insert(id.to_owned()) {
            self.save(&stored);
        }
    }

    pub fn note_outside_throttled(&self, now_ms: u64) {
        let mut counters = self.counters.locked();
        counters.outside_throttled.push(now_ms);
        let cutoff = now_ms.saturating_sub(DAY_MS);
        counters.outside_throttled.retain(|&at| at >= cutoff);
        self.activity
            .attention_event(AttentionMetric::BudgetThrottled);
    }

    pub fn note_ping_suppressed(&self, now_ms: u64) {
        let mut counters = self.counters.locked();
        counters.pings_suppressed.push(now_ms);
        let cutoff = now_ms.saturating_sub(DAY_MS);
        counters.pings_suppressed.retain(|&at| at >= cutoff);
    }

    pub fn inbound_summary(&self, now_ms: u64, teammate_asks_held: u32) -> InboundFirewallSummary {
        let mut counters = self.counters.locked();
        let cutoff = now_ms.saturating_sub(DAY_MS);
        counters.outside_throttled.retain(|&at| at >= cutoff);
        counters.pings_suppressed.retain(|&at| at >= cutoff);
        InboundFirewallSummary {
            outside_throttled_24h: counters.outside_throttled.len() as u32,
            pings_suppressed_24h: counters.pings_suppressed.len() as u32,
            teammate_asks_held,
        }
    }

    /// Assigns attention lane and optional Decision Deck release timestamp to a call.
    pub fn classify_call(
        &self,
        call: &PersonCall,
        taste_today: u32,
        now_ms: u64,
    ) -> (AttentionLane, Option<u64>) {
        let stored = self.state.locked();
        classify_with(
            &stored.policy,
            stored.flushed_through,
            call,
            taste_today,
            now_ms,
        )
    }

    /// Whether a push notification for `call` is allowed right now under quiet hours and deck rules.
    pub fn allows_push(&self, call: &PersonCall, taste_today: u32, now_ms: u64) -> bool {
        if is_urgent_breakthrough(call) {
            return true;
        }
        let stored = self.state.locked();
        if is_quiet(&stored.policy, now_ms) {
            drop(stored);
            self.note_quiet_hours_held(Some(&call.id));
            return false;
        }
        let (_, release_at) = classify_with(
            &stored.policy,
            stored.flushed_through,
            call,
            taste_today,
            now_ms,
        );
        if release_at.is_some_and(|at| at > now_ms) {
            return false;
        }
        if taste_today >= stored.policy.daily_taste_cap && call.raised_at > stored.flushed_through {
            return false;
        }
        true
    }

    pub fn snapshot(
        &self,
        calls: &[PersonCall],
        taste_today: u32,
        week_stats: (u32, u32, u8),
        teammate_asks_held: u32,
        now_ms: u64,
    ) -> AttentionSnapshot {
        let stored = self.state.locked();
        let policy = stored.policy.clone();
        let quiet_now = is_quiet(&policy, now_ms);
        let day_ago = now_ms.saturating_sub(DAY_MS);
        let week_ago = now_ms.saturating_sub(WEEK_MS);
        let auto_folded_24h = stored
            .folded_events
            .iter()
            .filter(|&&at| at >= day_ago)
            .count() as u32;
        let auto_folded_week = stored
            .folded_events
            .iter()
            .filter(|&&at| at >= week_ago)
            .count() as u32;
        let open_calls = calls.iter().filter(|call| call.waits_on_person());
        let mut deck_queued: u32 = 0;
        let mut immediate_open: u32 = 0;
        for call in open_calls {
            match call.lane {
                AttentionLane::DecisionDeck if call.deck_release_at.is_some() => {
                    deck_queued = deck_queued.saturating_add(1);
                }
                AttentionLane::Immediate => immediate_open = immediate_open.saturating_add(1),
                AttentionLane::DecisionDeck
                | AttentionLane::FoldedDigest
                | AttentionLane::Unknown => {}
            }
        }
        let next_deck_at =
            next_deck_window_ms(&policy, now_ms, taste_today >= policy.daily_taste_cap);
        drop(stored);
        let inbound = self.inbound_summary(now_ms, teammate_asks_held);
        AttentionSnapshot {
            policy,
            quiet_now,
            next_deck_at,
            deck_queued,
            immediate_open,
            taste_today,
            auto_folded_24h,
            outbound_sends_24h: 0,
            outbound_held: 0,
            outbound_bundled: 0,
            week: AttentionWeekStats {
                interrupts: week_stats.0,
                taste_answered: week_stats.1,
                first_pick_rate_pct: week_stats.2,
                auto_folded: auto_folded_week,
                outbound_held: 0,
            },
            inbound,
        }
    }
}

impl super::part::Part for AttentionKernel {
    fn flush(&self) {
        let stored = self.state.locked();
        self.save(&stored);
    }
}

pub fn is_deck_queued(call: &PersonCall) -> bool {
    call.waits_on_person()
        && call.lane == AttentionLane::DecisionDeck
        && call.deck_release_at.is_some()
}

pub fn is_urgent_breakthrough(call: &PersonCall) -> bool {
    call.outbound_hold
        || call.tab.is_some()
        || call
            .proof
            .as_ref()
            .is_some_and(|badge| badge.state == ProofState::Failed)
}

fn classify_with(
    policy: &AttentionPolicy,
    flushed_through: u64,
    call: &PersonCall,
    taste_today: u32,
    now_ms: u64,
) -> (AttentionLane, Option<u64>) {
    if is_urgent_breakthrough(call) {
        return (AttentionLane::Immediate, None);
    }
    let over_cap = taste_today >= policy.daily_taste_cap;
    if !over_cap && !policy.batch_all_taste_asks {
        return (AttentionLane::Immediate, None);
    }
    if call.raised_at <= flushed_through {
        return (AttentionLane::DecisionDeck, None);
    }
    let release = next_deck_window_ms(policy, call.raised_at, over_cap)
        .or_else(|| over_cap.then(|| local_midnight_ms(call.raised_at).saturating_add(DAY_MS)));
    let deferred = release.filter(|&at| at > now_ms || over_cap || is_quiet(policy, now_ms));
    (AttentionLane::DecisionDeck, deferred)
}

pub fn is_quiet(policy: &AttentionPolicy, now_ms: u64) -> bool {
    if !policy.quiet_hours_enabled {
        return false;
    }
    let start = policy.quiet_hours_start_min % 1440;
    let end = policy.quiet_hours_end_min % 1440;
    if start == end {
        return false;
    }
    let (cur_min, _) = local_day_offset(now_ms);
    if start < end {
        cur_min >= start && cur_min < end
    } else {
        cur_min >= start || cur_min < end
    }
}

pub fn next_deck_window_ms(
    policy: &AttentionPolicy,
    from_ms: u64,
    force_tomorrow: bool,
) -> Option<u64> {
    if policy.deck_windows_min.is_empty() {
        return None;
    }
    let mut windows: Vec<u16> = policy.deck_windows_min.iter().map(|&m| m % 1440).collect();
    windows.sort_unstable();
    windows.dedup();
    let from_sec_ms = (from_ms / 1000) * 1000;
    let (cur_min, sec_into_day) = local_day_offset(from_sec_ms);
    let midnight_ms = from_sec_ms.saturating_sub(sec_into_day.saturating_mul(1000));
    if !force_tomorrow {
        if let Some(&next) = windows.iter().find(|&&w| w > cur_min) {
            return Some(midnight_ms.saturating_add(u64::from(next) * 60_000));
        }
    }
    let first = *windows.first()?;
    Some(midnight_ms.saturating_add(DAY_MS + u64::from(first) * 60_000))
}

pub fn local_midnight_ms(now_ms: u64) -> u64 {
    let now_sec_ms = (now_ms / 1000) * 1000;
    let (_, sec_into_day) = local_day_offset(now_sec_ms);
    now_sec_ms.saturating_sub(sec_into_day.saturating_mul(1000))
}

fn local_day_offset(epoch_ms: u64) -> (u16, u64) {
    let secs = (epoch_ms / 1000) as i64;
    #[cfg(unix)]
    {
        let t = secs as libc::time_t;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        // SAFETY: `t` and `tm` are valid stack-allocated values passed to thread-safe `localtime_r`.
        let ok = unsafe { libc::localtime_r(&t, tm.as_mut_ptr()) };
        if !ok.is_null() {
            // SAFETY: `localtime_r` returned non-null, so `tm` is initialized.
            let tm = unsafe { tm.assume_init() };
            let h = tm.tm_hour.clamp(0, 23) as u64;
            let m = tm.tm_min.clamp(0, 59) as u64;
            let s = tm.tm_sec.clamp(0, 59) as u64;
            let mins = (h * 60 + m) as u16;
            return (mins, h * 3600 + m * 60 + s);
        }
    }
    let sec_of_day = (secs.rem_euclid(86_400)) as u64;
    ((sec_of_day / 60) as u16, sec_of_day)
}

pub fn plugin_slug(plugin: &str) -> &str {
    let trimmed = plugin.trim();
    let without_prefix = trimmed
        .strip_prefix("sikemux.")
        .or_else(|| trimmed.strip_prefix("mcp."))
        .unwrap_or(trimmed);
    without_prefix
        .split_once(':')
        .map_or(without_prefix, |(base, _)| base)
}

pub fn is_dev_or_ops_plugin(plugin: &str) -> bool {
    matches!(
        plugin_slug(plugin).to_ascii_lowercase().as_str(),
        "bitbucket"
            | "github"
            | "gitlab"
            | "forgejo"
            | "git"
            | "jira"
            | "linear"
            | "atlassian"
            | "confluence"
            | "notion"
            | "asana"
            | "todoist"
            | "figma"
            | "canva"
            | "google_drive"
            | "google_docs"
            | "google_sheets"
            | "webflow"
            | "context7"
            | "rundeck"
            | "aws"
            | "cloudflare"
            | "vercel"
            | "db"
            | "database"
            | "supabase"
            | "prisma"
            | "neon"
            | "netlify"
            | "railway"
            | "workos"
            | "docker"
            | "kubernetes"
            | "k8s"
            | "terraform"
            | "pulumi"
            | "sentry"
            | "posthog"
            | "datadog"
            | "signoz"
            | "huggingface"
            | "grafana"
            | "prometheus"
    )
}

pub fn now_ms() -> u64 {
    epoch_ms()
}

#[cfg(test)]
#[path = "attention_tests.rs"]
mod tests;
