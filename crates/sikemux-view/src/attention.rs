use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AttentionLane {
    #[default]
    Immediate,
    DecisionDeck,
    FoldedDigest,
    #[serde(other)]
    Unknown,
}

impl AttentionLane {
    pub fn is_immediate(&self) -> bool {
        matches!(self, Self::Immediate)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutboundScope {
    Recipient,
    Channel,
    Release,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OverflowMode {
    #[default]
    HoldForPersonCall,
    BundleIntoDigest,
    RejectWithBackoff,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundBudgetRule {
    pub id: String,
    pub scope: OutboundScope,
    pub target_pattern: String,
    pub max_sends: u32,
    pub window_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_window_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_cooldown_secs: Option<u64>,
    #[serde(default)]
    pub overflow: OverflowMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionPolicy {
    #[serde(default = "default_true")]
    pub quiet_hours_enabled: bool,
    #[serde(default)]
    pub quiet_hours_start_min: u16,
    #[serde(default = "default_quiet_end_min")]
    pub quiet_hours_end_min: u16,
    #[serde(default = "default_deck_windows")]
    pub deck_windows_min: Vec<u16>,
    #[serde(default = "default_daily_taste_cap")]
    pub daily_taste_cap: u32,
    #[serde(default)]
    pub batch_all_taste_asks: bool,
    #[serde(default = "default_true")]
    pub auto_fold_look: bool,
    #[serde(default)]
    pub mute_non_urgent_completion_pushes: bool,
    #[serde(default = "default_graduate_min_picks")]
    pub auto_graduate_min_picks: u32,
    #[serde(default = "default_graduate_min_match_pct")]
    pub auto_graduate_min_match_pct: u8,
    #[serde(default = "default_outside_max_concurrent")]
    pub outside_max_concurrent: u32,
    #[serde(default = "default_outside_hourly_write_cap")]
    pub outside_hourly_write_cap: u32,
    #[serde(default = "default_outside_hourly_read_cap")]
    pub outside_hourly_read_cap: u32,
    #[serde(default = "default_true")]
    pub suppress_worker_status_pings: bool,
    #[serde(default = "default_true")]
    pub outbound_budget_enabled: bool,
    #[serde(default = "default_outbound_rules")]
    pub outbound_rules: Vec<OutboundBudgetRule>,
}

fn default_true() -> bool {
    true
}

fn default_quiet_end_min() -> u16 {
    360
}

fn default_deck_windows() -> Vec<u16> {
    vec![630, 1050]
}

fn default_daily_taste_cap() -> u32 {
    12
}

fn default_graduate_min_picks() -> u32 {
    8
}

fn default_graduate_min_match_pct() -> u8 {
    90
}

fn default_outside_max_concurrent() -> u32 {
    4
}

fn default_outside_hourly_write_cap() -> u32 {
    30
}

fn default_outside_hourly_read_cap() -> u32 {
    300
}

pub fn default_outbound_rules() -> Vec<OutboundBudgetRule> {
    vec![
        OutboundBudgetRule {
            id: "default:recipient".into(),
            scope: OutboundScope::Recipient,
            target_pattern: "*".into(),
            max_sends: 5,
            window_secs: 24 * 3600,
            bundle_window_secs: None,
            release_cooldown_secs: None,
            overflow: OverflowMode::HoldForPersonCall,
        },
        OutboundBudgetRule {
            id: "default:channel".into(),
            scope: OutboundScope::Channel,
            target_pattern: "*".into(),
            max_sends: 20,
            window_secs: 24 * 3600,
            bundle_window_secs: Some(30 * 60),
            release_cooldown_secs: None,
            overflow: OverflowMode::HoldForPersonCall,
        },
        OutboundBudgetRule {
            id: "default:release".into(),
            scope: OutboundScope::Release,
            target_pattern: "*".into(),
            max_sends: 1,
            window_secs: 72 * 3600,
            bundle_window_secs: None,
            release_cooldown_secs: Some(72 * 3600),
            overflow: OverflowMode::HoldForPersonCall,
        },
    ]
}

impl Default for AttentionPolicy {
    fn default() -> Self {
        Self {
            quiet_hours_enabled: true,
            quiet_hours_start_min: 0,
            quiet_hours_end_min: default_quiet_end_min(),
            deck_windows_min: default_deck_windows(),
            daily_taste_cap: default_daily_taste_cap(),
            batch_all_taste_asks: false,
            auto_fold_look: true,
            mute_non_urgent_completion_pushes: false,
            auto_graduate_min_picks: default_graduate_min_picks(),
            auto_graduate_min_match_pct: default_graduate_min_match_pct(),
            outside_max_concurrent: default_outside_max_concurrent(),
            outside_hourly_write_cap: default_outside_hourly_write_cap(),
            outside_hourly_read_cap: default_outside_hourly_read_cap(),
            suppress_worker_status_pings: true,
            outbound_budget_enabled: true,
            outbound_rules: default_outbound_rules(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundHold {
    pub id: String,
    pub plugin: String,
    pub tool: String,
    pub scope: OutboundScope,
    pub target: String,
    pub reason: String,
    pub agent_id: String,
    pub project: String,
    pub at: u64,
    pub count_in_window: u32,
    pub limit: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledOutbound {
    pub id: String,
    pub plugin: String,
    pub tool: String,
    pub scope: OutboundScope,
    pub target: String,
    pub summary: String,
    pub agent_id: String,
    pub project: String,
    pub at: u64,
    pub release_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundBudgetSummary {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<OutboundBudgetRule>,
    #[serde(default)]
    pub sends_24h: u32,
    #[serde(default)]
    pub held_count: u32,
    #[serde(default)]
    pub bundled_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<OutboundHold>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bundled: Vec<BundledOutbound>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundFirewallSummary {
    #[serde(default)]
    pub outside_throttled_24h: u32,
    #[serde(default)]
    pub pings_suppressed_24h: u32,
    #[serde(default)]
    pub teammate_asks_held: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionWeekStats {
    #[serde(default)]
    pub interrupts: u32,
    #[serde(default)]
    pub taste_answered: u32,
    #[serde(default)]
    pub first_pick_rate_pct: u8,
    #[serde(default)]
    pub auto_folded: u32,
    #[serde(default)]
    pub outbound_held: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionSnapshot {
    pub policy: AttentionPolicy,
    #[serde(default)]
    pub quiet_now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_deck_at: Option<u64>,
    #[serde(default)]
    pub deck_queued: u32,
    #[serde(default)]
    pub immediate_open: u32,
    #[serde(default)]
    pub taste_today: u32,
    #[serde(default)]
    pub auto_folded_24h: u32,
    #[serde(default)]
    pub outbound_sends_24h: u32,
    #[serde(default)]
    pub outbound_held: u32,
    #[serde(default)]
    pub outbound_bundled: u32,
    #[serde(default)]
    pub week: AttentionWeekStats,
    #[serde(default)]
    pub inbound: InboundFirewallSummary,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionStateView {
    pub snapshot: AttentionSnapshot,
    pub outbound: OutboundBudgetSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deck_calls: Vec<crate::calls::PersonCall>,
}
