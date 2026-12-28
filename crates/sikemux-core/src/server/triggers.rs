//! Scheduled, webhook, CI, mod, and park triggers that prompt chats or create board cards.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sikemux_view::chat::{ChatTrigger, FiredRequest, TriggerWhen};
use sikemux_view::memory::Learned;
use sikemux_view::playbook::RunsAlone;

use crate::server::parts::Parts;

pub use sikemux_calls::triggers::{
    AddTriggerParams, HoldTriggerParams, TriggerOn, TriggerParams, TriggerWakes,
};

use super::kept::Kept;
use super::messages;
use super::wake::Wake;
use super::workspace::HeldChat;
use super::Core;

mod api;
mod check;
mod ci;
pub(crate) mod cloud;
pub mod dedupe;
mod dispatch;
mod github;
mod hooks;
pub mod mail;
mod on_mod;
mod park;
pub(crate) mod push_reminders;
pub(crate) mod repo_path;
mod rundeck;
mod store;
mod webhook_filter;

#[cfg(test)]
pub(crate) use api::take_first_for_firing;
use api::take_for_firing;
pub(crate) use api::{
    add, add_external_request_watch, add_own, cancel_ids, for_playbook, hold, list,
    list_external_requests, remove, remove_by_agent, remove_external_request_watch,
    schedule_wait_chaser, seed, validate_barrier_trigger_ref,
};
pub(crate) use ci::{ci_moved, waiting_on_ci};
use dispatch::fire;
#[cfg(test)]
pub(crate) use dispatch::push_for_test;
pub(crate) use dispatch::{
    check_now, external_waits, kept_here, mirror, next_after, pause, record, resume,
    sanitize_external_wait_text, settle, stood_down,
};
pub(crate) use hooks::{
    delivered, in_use_freed, line_left, line_turn_came, mod_removed, park_for_thing, park_in_line,
    pushed, HookDelivery,
};
pub(crate) use on_mod::{written as mod_written, Written as ModWritten};

const FILE: &str = "triggers.json";
const MIRRORED_FILE: &str = "mirrored-triggers.json";
const MAX_PER_AGENT: usize = 20;
const MAX_PER_BOARD: usize = 20;
const MAX_TRIGGERS: usize = 512;
const MAX_TITLE_CHARS: usize = 120;
const MAX_PROMPT_CHARS: usize = 8192;
const MIN_EVERY_SECONDS: u64 = 60;
const MAX_AHEAD_SECONDS: u64 = 366 * 24 * 60 * 60;
/// Repeating triggers missed while offline fire once within this grace window, else skip ahead.
const LATE_GRACE_MS: u64 = 15 * 60 * 1000;
const MAX_REQUEST_BYTES: usize = 24 * 1024;
const MAX_HELD_REQUESTS: usize = 10;
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// How a trigger is bound to external or local event sources during host replication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TriggerBinding {
    /// Org-scoped webhook subscription that follows project lease ownership.
    OrgHook,
    /// Scheduled or polling source (mail, CI, rundeck, check, mod watch, cron/interval).
    PollSource,
    /// Strictly host-local wait (build line, local lock, or closed local chat) — never replicated.
    HostLocal,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trigger {
    id: u64,
    agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    board: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_id: Option<u64>,
    title: String,
    prompt: String,
    when: TriggerWhen,
    next_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hook_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused: Option<HeldChat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ci: Option<ci::CiWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    park: Option<park::Park>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rundeck: Option<rundeck::RundeckRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check: Option<check::Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watch: Option<on_mod::Watch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mail: Option<mail::MailWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external_request: Option<super::external_requests::ExternalRequestWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    webhook_filter: Option<webhook_filter::WebhookFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    set: Option<Learned>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    held: Vec<FiredRequest>,
    /// Pre-sanitized callback prompts held while a chat is closed (e.g. external magic approval links).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    held_prompts: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    dropped: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    from_github: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cloud_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope_id: Option<String>,
    /// True when this trigger is a WorkWait chaser bound to `(work_project, work_id)` that
    /// prompts `agent_id` rather than launching a Standing Work run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    wait_chaser: bool,
    /// Hard remaining fire budget for bounded repeating triggers (e.g. WorkWait chasers).
    /// When `Some(n)`, `take_due` decrements on each fire and drops the trigger once it hits 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remaining_fires: Option<u32>,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl Trigger {
    fn rests(&self) -> bool {
        self.paused.is_some() || self.stopped.is_some()
    }

    fn waits_in_line(&self) -> bool {
        self.park.as_ref().is_some_and(park::Park::waits_in_line)
    }

    fn is_work_bound(&self) -> bool {
        self.work_id.is_some() && self.work_project.is_some() && !self.wait_chaser
    }

    fn is_project_scoped(&self) -> bool {
        self.board.is_some() || self.is_work_bound()
    }

    fn project_folder(&self) -> Option<&str> {
        if self.wait_chaser {
            return None;
        }
        self.work_project.as_deref().or(self.board.as_deref())
    }

    /// Post-push CI watches are core-owned and do not count as chat-owned waits.
    fn prompts(&self, agent_id: &str) -> bool {
        !self.is_project_scoped()
            && self.paused.is_none()
            && self.agent_id == agent_id
            && !self.after_push()
    }

    fn after_push(&self) -> bool {
        self.ci.as_ref().is_some_and(ci::CiWatch::after_push)
    }

    fn ends_with_chat(&self) -> bool {
        !self.is_project_scoped() && self.paused.is_none() && !self.after_push()
    }

    fn outlives_chat(&self) -> bool {
        let waits_on_work = self.ci.is_some()
            || self.park.is_some()
            || self.rundeck.is_some()
            || self.check.is_some();
        !waits_on_work && !matches!(self.when, TriggerWhen::Every { .. })
    }

    fn reopens_chat(&self) -> bool {
        self.paused.is_some()
            && self.stopped.is_none()
            && matches!(
                self.when,
                TriggerWhen::Once { .. } | TriggerWhen::Daily { .. }
            )
    }

    fn shown(&self) -> ChatTrigger {
        ChatTrigger {
            id: self.id,
            title: self.title.clone(),
            when: self.when.clone(),
            next_at: self.shown_next_at(),
        }
    }

    fn line(&self) -> RunsAlone {
        RunsAlone::Trigger {
            id: self.id,
            title: self.title.clone(),
            when: self.when.clone(),
            next_at: self.shown_next_at(),
            set: self.set.clone().map(Box::new),
            paused: self.stopped,
            from_github: self.from_github,
        }
    }

    fn binding(&self) -> TriggerBinding {
        if self.park.is_some() || self.paused.is_some() || self.wait_chaser {
            TriggerBinding::HostLocal
        } else if self.hook_id.is_some() || matches!(self.when, TriggerWhen::Webhook { .. }) {
            TriggerBinding::OrgHook
        } else {
            TriggerBinding::PollSource
        }
    }

    fn is_replicable(&self) -> bool {
        self.binding() != TriggerBinding::HostLocal
    }

    fn by_person(&self) -> bool {
        self.set.as_ref().is_some_and(|set| set.agent.is_none())
    }

    fn shown_next_at(&self) -> Option<u64> {
        match (&self.ci, &self.rundeck) {
            (Some(_), _) => None,
            (_, Some(run)) => Some(run.gives_up_at),
            _ => self.next_at,
        }
    }
}

struct Due {
    firing: Vec<Firing>,
    looking: Vec<u64>,
    moved: Vec<Trigger>,
    next: Option<u64>,
    acked_reminders: Vec<(Trigger, u64, Option<u64>)>,
}

struct InFlight {
    token: u64,
    trigger: Trigger,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    next_id: u64,
    triggers: Vec<Trigger>,
    #[serde(skip)]
    firing: Vec<InFlight>,
    #[serde(skip)]
    next_firing: u64,
}

impl Saved {
    fn start_firing(&mut self, core: &Arc<Core>, trigger: &Trigger) -> Option<FiringGuard> {
        if trigger.is_project_scoped() || trigger.after_push() {
            return None;
        }
        self.next_firing += 1;
        let token = self.next_firing;
        self.firing.push(InFlight {
            token,
            trigger: trigger.clone(),
        });
        Some(FiringGuard {
            core: core.clone(),
            token,
        })
    }
}

pub(crate) struct FiringGuard {
    core: Arc<Core>,
    token: u64,
}

impl Drop for FiringGuard {
    fn drop(&mut self) {
        self.core.triggers().finish_firing(self.token);
        super::finished::moved(&self.core);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplicatedTrigger {
    for_board: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<TriggerBinding>,
    title: String,
    prompt: String,
    when: TriggerWhen,
    next_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hook_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ci: Option<ci::CiWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rundeck: Option<rundeck::RundeckRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check: Option<check::Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watch: Option<on_mod::Watch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mail: Option<mail::MailWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external_request: Option<super::external_requests::ExternalRequestWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    webhook_filter: Option<webhook_filter::WebhookFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    set: Option<Learned>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    from_github: bool,
}

pub(crate) struct Triggers {
    kept: Kept,
    state: Mutex<Saved>,
    mirrored_kept: Kept,
    mirrored: Mutex<HashMap<String, Vec<ReplicatedTrigger>>>,
    pub(crate) wake: Wake,
    pub(crate) mail_wake: Arc<tokio::sync::Notify>,
    pub(crate) mail_state: mail::MailTriggerStore,
    dedupe: dedupe::DedupeStore,
    watched: Mutex<HashSet<String>>,
    gathering: Mutex<HashSet<u64>>,
    parked: Mutex<park::ParkIndex>,
    ci_looking: Mutex<HashMap<u64, Option<bool>>>,
    ci_recently_fired: Mutex<VecDeque<(String, String, u64)>>,
    scope_keys: Mutex<cloud::ScopeKeyMap>,
    scope_revocation_epochs: Mutex<cloud::RevocationEpochMap>,
}

struct Firing {
    trigger: Trigger,
    late: Option<Late>,
    last: bool,
    request: Option<FiredRequest>,
    in_flight: Option<FiringGuard>,
}

#[derive(Debug, PartialEq, Eq)]
enum Late {
    HostOff(u64),
    ChatClosed(u64),
    Held(u32),
}

impl super::part::Part for Triggers {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        if !waiting_on_ci(core).is_empty() {
            super::codehost::ci::start(core);
        }
        on_mod::gather_waiting(core);
        push_reminders::sync_all_active_async(core);
        vec![
            super::part::on_wake(core, |core| &core.triggers().wake, settle),
            tokio::spawn(park::serve(core.clone())),
            tokio::spawn(mail::serve(core.clone())),
        ]
    }
}

#[cfg(test)]
mod tests;
