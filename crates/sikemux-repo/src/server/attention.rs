use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::activity_log::{ActivityLog, AttentionMetric};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::attention::{
    AttentionLane, AttentionPolicy, AttentionSnapshot, AttentionWeekStats, BundledOutbound,
    InboundFirewallSummary, OutboundBudgetRule, OutboundBudgetSummary, OutboundHold, OutboundScope,
    OverflowMode,
};
use sikemux_view::calls::{CallKind, CallState, PersonCall};
use sikemux_view::proof::ProofState;

const FILE: &str = "attention-kernel.json";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const WEEK_MS: u64 = 7 * DAY_MS;
const MAX_SENDS_KEPT: usize = 2000;
const MAX_EVENTS_KEPT: usize = 2000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundSendRecord {
    pub at: u64,
    pub plugin: String,
    pub tool: String,
    pub scope: OutboundScope,
    pub target: String,
    pub agent_id: String,
    pub project: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredBundle {
    pub shown: BundledOutbound,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_agent: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OutboundCandidate {
    pub plugin: String,
    pub tool: String,
    pub scope: OutboundScope,
    pub target: String,
    pub display_target: String,
    pub summary: String,
    pub agent_id: String,
    pub project: String,
}

#[derive(Clone, Debug)]
pub enum OutboundDecision {
    Allow,
    Hold {
        reason: String,
        count: u32,
        limit: u32,
        retry_after_secs: u64,
    },
    Bundle {
        release_at: u64,
        reason: String,
    },
    Reject {
        reason: String,
        retry_after_secs: u64,
    },
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(default)]
    policy: AttentionPolicy,
    #[serde(default)]
    sends: Vec<OutboundSendRecord>,
    #[serde(default)]
    holds: Vec<OutboundHold>,
    #[serde(default)]
    bundled: Vec<StoredBundle>,
    #[serde(default)]
    held_events: Vec<u64>,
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
                    serde_json::from_slice(bytes)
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
        if let Ok(bytes) = serde_json::to_vec_pretty(stored) {
            if let Err(error) = sikemux_process::files::write_atomic(path, &bytes, true) {
                eprintln!("sikemux core: could not save attention kernel: {error}");
            }
        }
    }

    fn prune(stored: &mut Stored, now: u64) {
        let cutoff = now.saturating_sub(WEEK_MS);
        stored.sends.retain(|send| send.at >= cutoff);
        if stored.sends.len() > MAX_SENDS_KEPT {
            let extra = stored.sends.len() - MAX_SENDS_KEPT;
            stored.sends.drain(..extra);
        }
        stored.held_events.retain(|&at| at >= cutoff);
        if stored.held_events.len() > MAX_EVENTS_KEPT {
            let extra = stored.held_events.len() - MAX_EVENTS_KEPT;
            stored.held_events.drain(..extra);
        }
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

    pub fn note_outbound_rejected(&self) {
        self.activity
            .attention_event(AttentionMetric::BudgetThrottled);
    }

    pub fn has_explicit_rule(&self, candidate: &OutboundCandidate) -> bool {
        let stored = self.state.locked();
        stored.policy.outbound_rules.iter().any(|rule| {
            rule.scope == candidate.scope
                && rule.target_pattern.trim() != "*"
                && pattern_match_score(&rule.target_pattern, &candidate.plugin, &candidate.target)
                    .is_some()
        })
    }

    pub fn check_outbound(&self, candidate: &OutboundCandidate, now_ms: u64) -> OutboundDecision {
        let stored = self.state.locked();
        if !stored.policy.outbound_budget_enabled {
            return OutboundDecision::Allow;
        }
        let Some(rule) = matching_rule(&stored.policy.outbound_rules, candidate) else {
            return OutboundDecision::Allow;
        };

        if let Some(cooldown_secs) = rule.release_cooldown_secs.filter(|&secs| secs > 0) {
            let cooldown_ms = cooldown_secs.saturating_mul(1000);
            let latest = stored
                .sends
                .iter()
                .filter(|send| {
                    send.scope == candidate.scope
                        && send.target == candidate.target
                        && now_ms.saturating_sub(send.at) < cooldown_ms
                })
                .map(|send| send.at)
                .max();
            if let Some(last_at) = latest {
                let remaining_secs = last_at
                    .saturating_add(cooldown_ms)
                    .saturating_sub(now_ms)
                    .div_ceil(1000)
                    .max(1);
                let reason = format!(
                    "Release cooldown active for {} ({} left)",
                    candidate.display_target,
                    format_duration(remaining_secs)
                );
                return match rule.overflow {
                    OverflowMode::RejectWithBackoff => OutboundDecision::Reject {
                        reason,
                        retry_after_secs: remaining_secs,
                    },
                    OverflowMode::BundleIntoDigest => OutboundDecision::Bundle {
                        release_at: last_at.saturating_add(cooldown_ms),
                        reason,
                    },
                    OverflowMode::HoldForPersonCall | OverflowMode::Unknown => {
                        OutboundDecision::Hold {
                            reason,
                            count: 1,
                            limit: rule.max_sends,
                            retry_after_secs: remaining_secs,
                        }
                    }
                };
            }
        }

        let window_ms = rule.window_secs.saturating_mul(1000);
        let cutoff = now_ms.saturating_sub(window_ms);
        let mut oldest_in_window: Option<u64> = None;
        let mut count: u32 = 0;
        for send in &stored.sends {
            if send.scope == candidate.scope && send.target == candidate.target && send.at >= cutoff
            {
                count = count.saturating_add(1);
                oldest_in_window = Some(oldest_in_window.map_or(send.at, |cur| cur.min(send.at)));
            }
        }

        if count < rule.max_sends {
            return OutboundDecision::Allow;
        }

        let retry_after_secs = oldest_in_window
            .map(|oldest| {
                oldest
                    .saturating_add(window_ms)
                    .saturating_sub(now_ms)
                    .div_ceil(1000)
                    .max(1)
            })
            .unwrap_or(rule.window_secs.max(60));
        let reason = format!(
            "Outbound cap reached for {} ({}/{} in {})",
            candidate.display_target,
            count,
            rule.max_sends,
            format_duration(rule.window_secs)
        );
        match rule.overflow {
            OverflowMode::RejectWithBackoff => OutboundDecision::Reject {
                reason,
                retry_after_secs,
            },
            OverflowMode::BundleIntoDigest => {
                let bundle_ms = rule
                    .bundle_window_secs
                    .unwrap_or(30 * 60)
                    .saturating_mul(1000);
                OutboundDecision::Bundle {
                    release_at: now_ms.saturating_add(bundle_ms),
                    reason,
                }
            }
            OverflowMode::HoldForPersonCall | OverflowMode::Unknown => OutboundDecision::Hold {
                reason,
                count,
                limit: rule.max_sends,
                retry_after_secs,
            },
        }
    }

    pub fn record_send(&self, record: OutboundSendRecord) {
        let mut stored = self.state.locked();
        let now = record.at;
        stored.sends.push(record);
        Self::prune(&mut stored, now);
        self.save(&stored);
    }

    pub fn record_hold(&self, hold: OutboundHold) {
        let mut stored = self.state.locked();
        let now = hold.at;
        stored.holds.retain(|existing| existing.id != hold.id);
        stored.holds.push(hold);
        stored.held_events.push(now);
        Self::prune(&mut stored, now);
        self.save(&stored);
        self.activity
            .attention_event(AttentionMetric::BudgetThrottled);
    }

    pub fn clear_hold(&self, id: &str) {
        let mut stored = self.state.locked();
        let before = stored.holds.len();
        stored.holds.retain(|hold| hold.id != id);
        if stored.holds.len() != before {
            self.save(&stored);
        }
    }

    pub fn is_hold(&self, id: &str) -> bool {
        self.state.locked().holds.iter().any(|hold| hold.id == id)
    }

    pub fn queue_bundle(&self, bundle: StoredBundle) -> BundledOutbound {
        let mut stored = self.state.locked();
        let shown = bundle.shown.clone();
        stored.bundled.push(bundle);
        self.save(&stored);
        self.activity.attention_event(AttentionMetric::Batched);
        shown
    }

    pub fn get_bundle(&self, id: &str) -> Option<StoredBundle> {
        let stored = self.state.locked();
        stored
            .bundled
            .iter()
            .find(|item| item.shown.id == id)
            .cloned()
    }

    pub fn remove_bundle(&self, id: &str) -> Option<StoredBundle> {
        let mut stored = self.state.locked();
        let pos = stored.bundled.iter().position(|item| item.shown.id == id)?;
        let bundle = stored.bundled.remove(pos);
        self.save(&stored);
        Some(bundle)
    }

    pub fn take_bundle(&self, id: &str) -> Option<StoredBundle> {
        self.remove_bundle(id)
    }

    pub fn due_bundles(&self, now_ms: u64) -> Vec<StoredBundle> {
        let stored = self.state.locked();
        stored
            .bundled
            .iter()
            .filter(|item| item.shown.release_at <= now_ms)
            .cloned()
            .collect()
    }

    pub fn next_bundle_release_at(&self) -> Option<u64> {
        let stored = self.state.locked();
        stored
            .bundled
            .iter()
            .map(|item| item.shown.release_at)
            .min()
    }

    pub fn defer_bundle(&self, id: &str, release_at: u64) {
        let mut stored = self.state.locked();
        if let Some(item) = stored.bundled.iter_mut().find(|item| item.shown.id == id) {
            if release_at > item.shown.release_at {
                item.shown.release_at = release_at;
                self.save(&stored);
            }
        }
    }

    pub fn outbound_summary(&self, now_ms: u64) -> OutboundBudgetSummary {
        let stored = self.state.locked();
        let day_ago = now_ms.saturating_sub(DAY_MS);
        let sends_24h = stored
            .sends
            .iter()
            .filter(|send| send.at >= day_ago)
            .count() as u32;
        OutboundBudgetSummary {
            rules: stored.policy.outbound_rules.clone(),
            sends_24h,
            held_count: stored.holds.len() as u32,
            bundled_count: stored.bundled.len() as u32,
            held: stored.holds.clone(),
            bundled: stored.bundled.iter().map(|b| b.shown.clone()).collect(),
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
        if call.kind == CallKind::Look && call.from_person.is_none() && stored.policy.auto_fold_look
        {
            return false;
        }
        if is_quiet(&stored.policy, now_ms) {
            drop(stored);
            self.note_quiet_hours_held(Some(&call.id));
            return false;
        }
        if call.kind == CallKind::Taste {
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
            if taste_today >= stored.policy.daily_taste_cap
                && call.raised_at > stored.flushed_through
            {
                return false;
            }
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
        let sends_24h = stored
            .sends
            .iter()
            .filter(|send| send.at >= day_ago)
            .count() as u32;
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
        let outbound_held_week = stored
            .held_events
            .iter()
            .filter(|&&at| at >= week_ago)
            .count() as u32;
        let open_calls = calls
            .iter()
            .filter(|call| call.state == CallState::Open && call.snoozed_until.is_none());
        let mut deck_queued: u32 = 0;
        let mut immediate_open: u32 = 0;
        for call in open_calls {
            match call.lane {
                AttentionLane::DecisionDeck => deck_queued = deck_queued.saturating_add(1),
                AttentionLane::Immediate => immediate_open = immediate_open.saturating_add(1),
                AttentionLane::FoldedDigest | AttentionLane::Unknown => {}
            }
        }
        let next_deck_at =
            next_deck_window_ms(&policy, now_ms, taste_today >= policy.daily_taste_cap);
        let outbound_held = stored.holds.len() as u32;
        let outbound_bundled = stored.bundled.len() as u32;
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
            outbound_sends_24h: sends_24h,
            outbound_held,
            outbound_bundled,
            week: AttentionWeekStats {
                interrupts: week_stats.0,
                taste_answered: week_stats.1,
                first_pick_rate_pct: week_stats.2,
                auto_folded: auto_folded_week,
                outbound_held: outbound_held_week,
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

pub fn is_urgent_breakthrough(call: &PersonCall) -> bool {
    call.outbound_hold
        || call.secret
        || matches!(call.kind, CallKind::Access | CallKind::Do | CallKind::Money)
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
    if call.kind == CallKind::Look && call.from_person.is_none() && policy.auto_fold_look {
        return (AttentionLane::FoldedDigest, None);
    }
    if call.kind == CallKind::Taste {
        let over_cap = taste_today >= policy.daily_taste_cap;
        if !over_cap && !policy.batch_all_taste_asks {
            return (AttentionLane::Immediate, None);
        }
        if call.raised_at <= flushed_through {
            return (AttentionLane::DecisionDeck, None);
        }
        let release = next_deck_window_ms(policy, call.raised_at, over_cap);
        let deferred = release.filter(|&at| at > now_ms || over_cap || is_quiet(policy, now_ms));
        return (AttentionLane::DecisionDeck, deferred);
    }
    (AttentionLane::Immediate, None)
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
    let (cur_min, sec_into_day) = local_day_offset(from_ms);
    let midnight_ms = from_ms.saturating_sub(sec_into_day.saturating_mul(1000));
    if !force_tomorrow {
        if let Some(&next) = windows.iter().find(|&&w| w > cur_min) {
            return Some(midnight_ms.saturating_add(u64::from(next) * 60_000));
        }
    }
    let first = *windows.first()?;
    Some(midnight_ms.saturating_add(DAY_MS + u64::from(first) * 60_000))
}

pub fn local_midnight_ms(now_ms: u64) -> u64 {
    let (_, sec_into_day) = local_day_offset(now_ms);
    now_ms.saturating_sub(sec_into_day.saturating_mul(1000))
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
    trimmed
        .strip_prefix("sikemux.")
        .or_else(|| trimmed.strip_prefix("mcp."))
        .unwrap_or(trimmed)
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

pub fn is_default_outbound_plugin(plugin: &str) -> bool {
    matches!(
        plugin_slug(plugin).to_ascii_lowercase().as_str(),
        "gmail"
            | "email"
            | "mail"
            | "outlook"
            | "resend"
            | "sendgrid"
            | "mailgun"
            | "postmark"
            | "slack"
            | "discord"
            | "telegram"
            | "whatsapp"
            | "teams"
            | "sms"
            | "twilio"
            | "intercom"
            | "hubspot"
            | "zendesk"
            | "freshdesk"
            | "salesforce"
            | "front"
            | "helpscout"
            | "crisp"
            | "google_calendar"
            | "calendar"
            | "cal"
            | "calendly"
            | "stripe"
            | "paypal"
            | "paddle"
            | "lemonsqueezy"
            | "braintree"
            | "square"
            | "twitter"
            | "x"
            | "linkedin"
            | "reddit"
            | "mastodon"
            | "bluesky"
            | "hackernews"
            | "medium"
            | "substack"
            | "ghost"
            | "wordpress"
            | "mailchimp"
            | "convertkit"
            | "beehiiv"
            | "instagram"
            | "facebook"
            | "youtube"
            | "tiktok"
            | "googleplay"
            | "appstore"
    )
}

fn is_email_slug(slug: &str) -> bool {
    matches!(
        slug,
        "gmail" | "email" | "mail" | "outlook" | "resend" | "sendgrid" | "mailgun" | "postmark"
    )
}

fn matching_rule<'a>(
    rules: &'a [OutboundBudgetRule],
    candidate: &OutboundCandidate,
) -> Option<&'a OutboundBudgetRule> {
    let allow_wildcard = !is_dev_or_ops_plugin(&candidate.plugin);
    let scoped = rules.iter().filter(|rule| rule.scope == candidate.scope);
    let mut best: Option<(&OutboundBudgetRule, usize)> = None;
    for rule in scoped {
        if rule.target_pattern.trim() == "*" && !allow_wildcard {
            continue;
        }
        let score = pattern_match_score(&rule.target_pattern, &candidate.plugin, &candidate.target);
        if let Some(score) = score {
            if best.is_none_or(|(_, cur)| score > cur) {
                best = Some((rule, score));
            }
        }
    }
    best.map(|(rule, _)| rule)
}

fn extract_raw_target<'a>(plugin: &str, slug: &str, target: &'a str) -> Option<&'a str> {
    let after_scope = target
        .strip_prefix("channel:")
        .or_else(|| target.strip_prefix("recipient:"))
        .or_else(|| target.strip_prefix("release:"))
        .or_else(|| target.strip_prefix("other:"))
        .unwrap_or(target);
    let lower = after_scope.to_ascii_lowercase();
    let plugin_prefix = format!("{}:", plugin.to_ascii_lowercase());
    if lower.starts_with(&plugin_prefix) {
        return after_scope
            .get(plugin_prefix.len()..)
            .filter(|s| !s.is_empty());
    }
    let slug_prefix = format!("{slug}:");
    if lower.starts_with(&slug_prefix) {
        return after_scope
            .get(slug_prefix.len()..)
            .filter(|s| !s.is_empty());
    }
    after_scope
        .split_once(':')
        .map(|(_, rest)| rest)
        .filter(|s| !s.is_empty())
}

fn pattern_match_score(pattern: &str, plugin: &str, target: &str) -> Option<usize> {
    let pattern = pattern.trim();
    if pattern == "*" {
        return Some(1);
    }
    let slug_lower = plugin_slug(plugin).to_ascii_lowercase();
    let plugin_lower = plugin.to_ascii_lowercase();
    let target_lower = target.to_ascii_lowercase();
    let full_lower = format!("{plugin_lower}:{target_lower}");
    let raw_target = extract_raw_target(plugin, &slug_lower, target).map(str::to_ascii_lowercase);
    let slug_target = raw_target
        .as_deref()
        .map(|raw| format!("{slug_lower}:{raw}"));
    let plugin_target = raw_target
        .as_deref()
        .map(|raw| format!("{plugin_lower}:{raw}"));
    let email_target = is_email_slug(&slug_lower)
        .then(|| raw_target.as_deref().map(|raw| format!("email:{raw}")))
        .flatten();
    let pattern_lower = pattern.to_ascii_lowercase();

    if pattern_lower == target_lower
        || pattern_lower == full_lower
        || raw_target.as_deref() == Some(pattern_lower.as_str())
        || slug_target.as_deref() == Some(pattern_lower.as_str())
        || plugin_target.as_deref() == Some(pattern_lower.as_str())
        || email_target.as_deref() == Some(pattern_lower.as_str())
    {
        return Some(100 + pattern.len());
    }
    if let Some(prefix) = pattern_lower.strip_suffix('*') {
        let slug_full = format!("{slug_lower}:{target_lower}");
        let email_alias = prefix == "email:" && is_email_slug(&slug_lower);
        if target_lower.starts_with(prefix)
            || full_lower.starts_with(prefix)
            || plugin_lower.starts_with(prefix)
            || slug_full.starts_with(prefix)
            || slug_lower.starts_with(prefix)
            || raw_target
                .as_deref()
                .is_some_and(|raw| raw.starts_with(prefix))
            || slug_target
                .as_deref()
                .is_some_and(|st| st.starts_with(prefix))
            || plugin_target
                .as_deref()
                .is_some_and(|pt| pt.starts_with(prefix))
            || email_target
                .as_deref()
                .is_some_and(|et| et.starts_with(prefix))
            || email_alias
        {
            return Some(10 + prefix.len());
        }
    }
    None
}

fn format_duration(secs: u64) -> String {
    if secs >= 3600 {
        let hours = secs.div_ceil(3600);
        format!("{hours}h")
    } else if secs >= 60 {
        let mins = secs.div_ceil(60);
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

pub fn now_ms() -> u64 {
    epoch_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel() -> AttentionKernel {
        let activity = Arc::new(ActivityLog::new(None));
        AttentionKernel::new(None, activity)
    }

    #[test]
    fn under_cap_sends_are_not_bundled_and_over_cap_sends_bundle() {
        let attention = kernel();
        let mut policy = attention.policy();
        policy.outbound_rules = vec![OutboundBudgetRule {
            id: "slack-digest".into(),
            scope: OutboundScope::Channel,
            target_pattern: "slack:*".into(),
            max_sends: 3,
            window_secs: 3600,
            bundle_window_secs: Some(30 * 60),
            release_cooldown_secs: None,
            overflow: OverflowMode::BundleIntoDigest,
        }];
        attention.set_policy(policy);

        let now = 1_700_000_000_000u64;
        let cand = OutboundCandidate {
            plugin: "mcp.slack".into(),
            tool: "slack_send_message".into(),
            scope: OutboundScope::Channel,
            target: "channel:mcp.slack:#general".into(),
            display_target: "mcp.slack (#general)".into(),
            summary: "mcp.slack.send_message".into(),
            agent_id: "agent-1".into(),
            project: "/repo".into(),
        };

        for i in 0..3 {
            assert!(
                matches!(
                    attention.check_outbound(&cand, now + i * 1000),
                    OutboundDecision::Allow
                ),
                "send #{} under max_sends=3 must be allowed, not bundled",
                i + 1
            );
            attention.record_send(OutboundSendRecord {
                at: now + i * 1000,
                plugin: cand.plugin.clone(),
                tool: cand.tool.clone(),
                scope: cand.scope,
                target: cand.target.clone(),
                agent_id: cand.agent_id.clone(),
                project: cand.project.clone(),
            });
        }

        assert!(matches!(
            attention.check_outbound(&cand, now + 10_000),
            OutboundDecision::Bundle { .. }
        ));
    }

    #[test]
    fn pattern_match_score_matches_per_channel_and_per_recipient_rules() {
        assert!(is_dev_or_ops_plugin("mcp.confluence"));
        assert!(is_dev_or_ops_plugin("confluence"));

        let slack_target = "channel:mcp.slack:#alerts-prod";
        let wildcard = pattern_match_score("slack:*", "mcp.slack", slack_target).unwrap();
        let prefix = pattern_match_score("slack:#alerts*", "mcp.slack", slack_target).unwrap();
        let exact = pattern_match_score("slack:#alerts-prod", "mcp.slack", slack_target).unwrap();
        assert!(exact > prefix && prefix > wildcard);
        assert!(pattern_match_score("slack:#other", "mcp.slack", slack_target).is_none());

        let gmail_target = "recipient:mcp.gmail:abc123def456";
        let email_wild = pattern_match_score("email:*", "mcp.gmail", gmail_target).unwrap();
        let email_exact =
            pattern_match_score("email:abc123def456", "mcp.gmail", gmail_target).unwrap();
        let gmail_exact =
            pattern_match_score("gmail:abc123def456", "mcp.gmail", gmail_target).unwrap();
        assert!(email_exact > email_wild);
        assert!(gmail_exact > email_wild);
    }

    #[test]
    fn bundle_helpers_keep_until_removed_and_report_due() {
        let attention = kernel();
        let shown = BundledOutbound {
            id: "b1".into(),
            plugin: "mcp.slack".into(),
            tool: "slack_send_message".into(),
            scope: OutboundScope::Channel,
            target: "channel:mcp.slack:#general".into(),
            summary: "hello".into(),
            agent_id: "a1".into(),
            project: "/repo".into(),
            at: 1000,
            release_at: 2000,
        };
        attention.queue_bundle(StoredBundle {
            shown,
            arguments: serde_json::json!({ "channel": "#general", "text": "hello" }),
            caller_agent: Some("@Agent".into()),
        });
        assert!(attention.get_bundle("b1").is_some());
        assert!(attention.due_bundles(1500).is_empty());
        assert_eq!(attention.due_bundles(2000).len(), 1);
        attention.defer_bundle("b1", 5000);
        assert!(attention.due_bundles(2000).is_empty());
        assert_eq!(attention.next_bundle_release_at(), Some(5000));
        assert!(attention.remove_bundle("b1").is_some());
        assert!(attention.get_bundle("b1").is_none());
    }

    #[test]
    fn taste_asks_deliver_immediately_until_daily_cap_or_batch_all_mode() {
        let attention = kernel();
        let mut policy = attention.policy();
        policy.quiet_hours_enabled = false;
        policy.daily_taste_cap = 12;
        policy.batch_all_taste_asks = false;
        attention.set_policy(policy.clone());

        let now = 1_700_000_000_000u64;
        let call: PersonCall = serde_json::from_value(serde_json::json!({
            "id": "c1",
            "project": "/repo",
            "kind": "taste",
            "asker": { "agentId": "a1", "name": "Agent", "cli": "claude" },
            "question": "Pick a color",
            "options": [],
            "canHandBack": false,
            "raisedAt": now,
            "state": "open"
        }))
        .unwrap();

        let (lane, release) = attention.classify_call(&call, 0, now);
        assert_eq!(lane, AttentionLane::Immediate);
        assert_eq!(release, None);
        assert!(attention.allows_push(&call, 0, now));

        let (lane_at_cap, release_at_cap) = attention.classify_call(&call, 12, now);
        assert_eq!(lane_at_cap, AttentionLane::DecisionDeck);
        assert!(release_at_cap.is_some());
        assert!(!attention.allows_push(&call, 12, now));

        policy.batch_all_taste_asks = true;
        attention.set_policy(policy);
        let (lane_batched, release_batched) = attention.classify_call(&call, 0, now);
        assert_eq!(lane_batched, AttentionLane::DecisionDeck);
        assert!(release_batched.is_some());
        assert!(!attention.allows_push(&call, 0, now));
    }

    #[test]
    fn outbound_budget_toggle_and_empty_rules_persist_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let activity = Arc::new(ActivityLog::new(None));
        let attention = AttentionKernel::new(Some(dir.path()), Arc::clone(&activity));
        let now = 1_700_000_000_000u64;
        let cand = OutboundCandidate {
            plugin: "mcp.gmail".into(),
            tool: "gmail_send_email".into(),
            scope: OutboundScope::Recipient,
            target: "recipient:mcp.gmail:abc123def456".into(),
            display_target: "mcp.gmail recipient (example.com)".into(),
            summary: "hello".into(),
            agent_id: "a1".into(),
            project: "/repo".into(),
        };
        for i in 0..5 {
            attention.record_send(OutboundSendRecord {
                at: now + i * 1000,
                plugin: cand.plugin.clone(),
                tool: cand.tool.clone(),
                scope: cand.scope,
                target: cand.target.clone(),
                agent_id: cand.agent_id.clone(),
                project: cand.project.clone(),
            });
        }
        assert!(matches!(
            attention.check_outbound(&cand, now + 10_000),
            OutboundDecision::Hold { limit: 5, .. }
        ));

        let mut policy = attention.policy();
        policy.outbound_budget_enabled = false;
        attention.set_policy(policy);
        assert!(matches!(
            attention.check_outbound(&cand, now + 10_000),
            OutboundDecision::Allow
        ));

        let mut cleared = attention.policy();
        cleared.outbound_budget_enabled = true;
        cleared.outbound_rules.clear();
        attention.set_policy(cleared);

        let reloaded = AttentionKernel::new(Some(dir.path()), activity);
        assert!(reloaded.policy().outbound_rules.is_empty());
        assert!(matches!(
            reloaded.check_outbound(&cand, now + 10_000),
            OutboundDecision::Allow
        ));
    }

    #[test]
    fn teammate_share_look_bypasses_auto_fold_and_allows_push() {
        let attention = kernel();
        let mut policy = attention.policy();
        policy.quiet_hours_enabled = false;
        policy.auto_fold_look = true;
        attention.set_policy(policy);

        let now = 1_700_000_000_000u64;
        let agent_look: PersonCall = serde_json::from_value(serde_json::json!({
            "id": "look-agent",
            "project": "/repo",
            "kind": "look",
            "asker": { "agentId": "a1", "name": "Agent", "cli": "claude" },
            "question": "Check the artifact",
            "options": [{ "id": "seen", "label": "Seen" }],
            "canHandBack": false,
            "raisedAt": now,
            "state": "open"
        }))
        .unwrap();
        let (lane, _) = attention.classify_call(&agent_look, 0, now);
        assert_eq!(lane, AttentionLane::FoldedDigest);
        assert!(!attention.allows_push(&agent_look, 0, now));

        let teammate_look: PersonCall = serde_json::from_value(serde_json::json!({
            "id": "look-share",
            "project": "/repo",
            "kind": "look",
            "asker": { "agentId": "", "name": "Alice", "cli": "" },
            "fromPerson": { "member": "mem-1", "name": "Alice" },
            "question": "Alice shared an artifact",
            "options": [{ "id": "seen", "label": "Seen" }],
            "pick": "seen",
            "canHandBack": false,
            "raisedAt": now,
            "state": "open"
        }))
        .unwrap();
        let (lane, release) = attention.classify_call(&teammate_look, 0, now);
        assert_eq!(lane, AttentionLane::Immediate);
        assert_eq!(release, None);
        assert!(attention.allows_push(&teammate_look, 0, now));
    }
}
