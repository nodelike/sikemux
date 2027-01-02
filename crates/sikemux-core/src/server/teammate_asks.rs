//! Per-project Pause/Resume switch and inbound firewall controls for outside MCP callers and
//! worker status pings. Same-org teammates are auto-trusted.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::kept::Kept as KeptFile;
use super::roster;
use super::Core;
use crate::server::parts::Parts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;

const FILE: &str = "teammates.json";
const HOUR_MS: u64 = 60 * 60 * 1000;
const PING_WINDOW_MS: u64 = 10 * 60 * 1000;
const PING_BURST_CAP: usize = 3;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    #[serde(default)]
    paused_projects: BTreeSet<String>,
}

#[derive(Default)]
struct OutsideGate {
    in_flight: HashMap<String, usize>,
    reads: HashMap<String, Vec<u64>>,
    writes: HashMap<String, Vec<u64>>,
    ping_bursts: HashMap<String, Vec<u64>>,
}

pub(crate) struct Teammates {
    kept: Mutex<Kept>,
    outside_gate: Mutex<OutsideGate>,
}

impl Teammates {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = KeptFile::new(data_dir, FILE);
        let kept: Kept = file.load();
        Self {
            kept: Mutex::new(kept),
            outside_gate: Mutex::default(),
        }
    }

    pub(crate) fn is_project_paused(&self, project: &str) -> bool {
        let norm = normalize_project_key(project);
        let kept = self.kept.locked();
        kept.paused_projects
            .iter()
            .any(|p| normalize_project_key(p) == norm)
    }
}

fn normalize_project_key(project: &str) -> &str {
    project.trim().trim_end_matches('/')
}

pub(crate) fn is_project_paused(core: &Core, project: &str) -> bool {
    let teammates = &core.harness().mailbox.asks.teammates;
    if teammates.is_project_paused(project) {
        return true;
    }
    crate::server::board::project_at(core, project)
        .ok()
        .is_some_and(|resolved| teammates.is_project_paused(&resolved))
}

pub(crate) struct OutsidePermit {
    core: Arc<Core>,
    caller_id: Option<String>,
}

impl Drop for OutsidePermit {
    fn drop(&mut self) {
        let Some(caller_id) = &self.caller_id else {
            return;
        };
        let mut gate = self
            .core
            .harness()
            .mailbox
            .asks
            .teammates
            .outside_gate
            .locked();
        if let Some(count) = gate.in_flight.get_mut(caller_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                gate.in_flight.remove(caller_id);
            }
        }
    }
}

pub(crate) fn enter_outside(
    core: &Arc<Core>,
    caller_id: &str,
    caller_label: &str,
    writes: bool,
    counts_concurrent: bool,
) -> Result<OutsidePermit, String> {
    let policy = core.attention().policy();
    let max_concurrent = policy.outside_max_concurrent as usize;
    let hourly_cap = if writes {
        policy.outside_hourly_write_cap as usize
    } else {
        policy.outside_hourly_read_cap as usize
    };
    let now = epoch_ms();
    let cutoff = now.saturating_sub(HOUR_MS);
    let mut gate = core.harness().mailbox.asks.teammates.outside_gate.locked();
    if counts_concurrent && max_concurrent > 0 {
        let active = gate.in_flight.get(caller_id).copied().unwrap_or(0);
        if active >= max_concurrent {
            drop(gate);
            core.attention().note_outside_throttled(now);
            return Err(format!(
                "Rate limit reached for {caller_label}: {active}/{max_concurrent} concurrent calls active."
            ));
        }
    }
    if hourly_cap > 0 {
        let history = if writes {
            gate.writes.entry(caller_id.to_owned()).or_default()
        } else {
            gate.reads.entry(caller_id.to_owned()).or_default()
        };
        history.retain(|&at| at >= cutoff);
        if history.len() >= hourly_cap {
            let retry_after = history
                .first()
                .map(|&oldest| {
                    oldest
                        .saturating_add(HOUR_MS)
                        .saturating_sub(now)
                        .div_ceil(1000)
                        .max(1)
                })
                .unwrap_or(60);
            drop(gate);
            core.attention().note_outside_throttled(now);
            return Err(format!(
                "Rate limit reached for {caller_label}: {hourly_cap} {} calls/hour exceeded. Retry after {retry_after}s.",
                if writes { "write" } else { "read" }
            ));
        }
        history.push(now);
    }
    let tracked_caller = if counts_concurrent {
        *gate.in_flight.entry(caller_id.to_owned()).or_insert(0) += 1;
        Some(caller_id.to_owned())
    } else {
        None
    };
    Ok(OutsidePermit {
        core: core.clone(),
        caller_id: tracked_caller,
    })
}

pub(crate) fn intercept_worker_status_ping(
    core: &Core,
    from: &str,
    target: &roster::Listed,
    text: &str,
) -> Option<Value> {
    if !core.attention().policy().suppress_worker_status_pings {
        return None;
    }
    let parent = core.names().get(from).and_then(|named| named.parent);
    let target_is_chief = super::chief::all(core).contains(&target.agent_id);
    if parent.as_deref() != Some(target.agent_id.as_str()) && !target_is_chief {
        return None;
    }
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let looks_like_ping = trimmed.len() <= 140
        && (lower.starts_with("status")
            || lower.starts_with("ping")
            || lower.starts_with("still working")
            || lower.starts_with("update:")
            || lower == "ack"
            || lower == "acknowledged");
    if !looks_like_ping {
        return None;
    }
    let now = epoch_ms();
    let cutoff = now.saturating_sub(PING_WINDOW_MS);
    let mut gate = core.harness().mailbox.asks.teammates.outside_gate.locked();
    let entry = gate.ping_bursts.entry(from.to_owned()).or_default();
    entry.retain(|&at| at >= cutoff);
    if entry.len() >= PING_BURST_CAP {
        return Some(
            super::delivery_contract::DeliveryReceipt::new(
                target.agent_id.clone(),
                target.agent_id.clone(),
                super::delivery_contract::DELIVERY_NOT_SENT,
                "status_ping_rate_limited (do_not_retry; continue working and report only on completion or blocker)",
            )
            .into_value(),
        );
    }
    entry.push(now);
    None
}
