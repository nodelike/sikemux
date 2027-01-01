//! Plugin tools the person approves each call to. The tool's check says what
//! the person is asked, the question goes straight to them, and what they pick
//! decides whether the tool's method runs. The question is kept like any other,
//! but the call's arguments may hold a password, so they live in the Keychain.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::protocol::HarnessRequest;

use super::edits::commit;
use super::plugins::{self, Gated};
use super::questions;
use super::Core;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{CoreError, CoreResult};
use sikemux_plugin_api::vault::{as_caller, Caller};
use sikemux_process::sync::Locked;
use sikemux_repo::server::attention::{OutboundCandidate, OutboundSendRecord};
use sikemux_trust::{canonical_json_digest, ExactCallToken};
use sikemux_view::attention::{OutboundHold, OutboundScope};
use sikemux_view::calls::{
    AnswerCallParams, ApprovalAttachment, ApprovalEdits, ApprovalPreview, ApprovalRecipient,
    ApprovalRecipientRole, ApprovalRecipientScope, ApprovalTaintedEgress,
    BatchAnswerCallItemResult, BatchAnswerCallsParams, BatchAnswerCallsResult,
    BatchApprovalDecision,
};
use sikemux_view::questions::QuestionChoice;

const MAX_SETTLE_RESULT_BYTES: usize = 4_096;
/// Maximum body bytes included in a structured approval preview (kept inside question card budget).
const MAX_APPROVAL_BODY_PREVIEW_BYTES: usize = 6 * 1024;
/// Maximum number of approvals that may be resolved in one atomic batch call.
const MAX_BATCH_APPROVAL_IDS: usize = 50;
/// Allowlisted text fields that can be edited inline on external publish approvals.
const EXTERNAL_PUBLISH_EDITABLE_KEYS: &[&str] =
    &["subject", "title", "body", "text", "content", "message"];
/// Commits a push's card lists; the rest are counted.
const MAX_PUSH_COMMITS: usize = 10;
/// Human approval asks can wait for the person to review before expiring.
const APPROVAL_GRANT_TTL_MS: u64 = 24 * 60 * 60 * 1_000;

/// A development build keeps entries of its own, so it never reads or deletes the
/// installed app's.
#[cfg(not(test))]
const SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-approval-dev"
} else {
    "sikemux-approval"
};
#[cfg(test)]
const SERVICE: &str = "sikemux-approval-test";

/// What a choice on the card does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Does {
    /// Runs the tool's method as the agent called it.
    Approve,
    Decline,
}

#[derive(Deserialize)]
struct Offered {
    label: String,
    #[serde(default)]
    detail: Option<String>,
    does: Does,
}

/// What the person is asked, as the tool's check answers it.
#[derive(Deserialize)]
struct Proposal {
    header: String,
    text: String,
    choices: Vec<Offered>,
}

/// The part of a call that may hold a password: what the agent called it with.
#[derive(Serialize, Deserialize)]
pub(crate) struct Held {
    arguments: Value,
    caller: Caller,
    /// Optional resolved server-side fields (e.g. a fetched mail draft) merged under `arguments`
    /// when applying partial inline edits during Edit & Approve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_base: Option<Value>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BudgetRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hold_id: Option<String>,
    pub(crate) plugin: String,
    pub(crate) tool: String,
    pub(crate) scope: OutboundScope,
    pub(crate) target: String,
    pub(crate) agent_id: String,
    pub(crate) project: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ApprovalDedupKey {
    agent_id: String,
    plugin: String,
    method: String,
    args_hash: String,
}

#[derive(Clone)]
struct OpenApprovalMeta {
    dedup_key: Option<ApprovalDedupKey>,
    hold_id: Option<String>,
}

#[derive(Default)]
struct ApprovalTracker {
    open: HashMap<String, OpenApprovalMeta>,
    settling_holds: HashSet<String>,
    dropped_holds: HashSet<String>,
}

fn tracker() -> &'static Mutex<ApprovalTracker> {
    static TRACKER: OnceLock<Mutex<ApprovalTracker>> = OnceLock::new();
    TRACKER.get_or_init(Mutex::default)
}

struct SettlingHoldGuard(Option<String>);

impl SettlingHoldGuard {
    fn enter(hold_id: Option<&str>) -> Self {
        let Some(id) = hold_id else {
            return Self(None);
        };
        let mut guard = tracker().locked();
        guard.settling_holds.insert(id.to_owned());
        guard.dropped_holds.remove(id);
        Self(Some(id.to_owned()))
    }
}

impl Drop for SettlingHoldGuard {
    fn drop(&mut self) {
        if let Some(id) = self.0.take() {
            tracker().locked().settling_holds.remove(&id);
        }
    }
}

fn hash_arguments(arguments: &Value) -> String {
    canonical_json_digest(arguments)
}

fn issue_exact_call_token(
    core: &Core,
    agent_id: &str,
    plugin: &str,
    method: &str,
    agent_tool: Option<&str>,
    arguments: &Value,
) -> Result<ExactCallToken, String> {
    let binding =
        plugins::exact_call_binding(core, agent_id, plugin, method, agent_tool, arguments);
    core.exact_call_auth()
        .issue(binding, APPROVAL_GRANT_TTL_MS)
        .map_err(|error| format!("failed to issue exact-call authorization token: {error}"))
}

fn has_duplicate_open_approval(core: &Core, key: &ApprovalDedupKey) -> bool {
    let open_ids = core.harness().questions.open_ids();
    if open_ids.is_empty() {
        return false;
    }
    let guard = tracker().locked();
    open_ids.iter().any(|qid| {
        guard
            .open
            .get(qid)
            .and_then(|meta| meta.dedup_key.as_ref())
            .is_some_and(|existing| existing == key)
    })
}

/// Clears any `OutboundHold` whose backing approval question was withdrawn or dropped.
pub(crate) fn prune_dropped_holds(core: &Core) {
    let to_clear: Vec<String> = {
        let mut guard = tracker().locked();
        if guard.dropped_holds.is_empty() {
            return;
        }
        let tracker = &mut *guard;
        let open_ids = core.harness().questions.open_ids();
        let live_holds: HashSet<String> = open_ids
            .iter()
            .filter_map(|qid| tracker.open.get(qid)?.hold_id.clone())
            .collect();
        let settling = &tracker.settling_holds;
        let mut clear = Vec::new();
        tracker.dropped_holds.retain(|hold_id| {
            if live_holds.contains(hold_id) {
                return false;
            }
            if settling.contains(hold_id) {
                return true;
            }
            clear.push(hold_id.clone());
            false
        });
        clear
    };
    let mut cleared_any = false;
    for hold_id in to_clear {
        if core.attention().is_hold(&hold_id) {
            core.attention().clear_hold(&hold_id);
            cleared_any = true;
        }
    }
    if cleared_any {
        core.changed(What::View);
    }
}

/// A call waiting on the person, kept with its question; what it holds is kept apart.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Approval {
    plugin: String,
    method: String,
    #[serde(default)]
    direct: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    args_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    budget: Option<BudgetRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exact_call_token: Option<ExactCallToken>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    tainted_egress: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    taint_sources: Vec<String>,
    /// Rich structured preview rendered by clients (full resolved mail/draft preview, recipient
    /// classification, attachments, tainted-egress badge, editable fields, and batch key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<ApprovalPreview>,
    /// What each of the question's choices does, in their order.
    does: Vec<Does>,
    #[serde(skip)]
    held: Option<Arc<Held>>,
}

impl Approval {
    /// The choice that runs the call, by its place among the question's choices.
    pub(crate) fn approving(&self) -> Option<usize> {
        (self.does.iter()).position(|does| matches!(does, Does::Approve))
    }

    /// The choice that turns the call down, by its place among the question's choices.
    pub(crate) fn declining(&self) -> Option<usize> {
        (self.does.iter()).position(|does| matches!(does, Does::Decline))
    }

    pub(crate) fn preview(&self) -> Option<&ApprovalPreview> {
        self.preview.as_ref()
    }

    pub(crate) fn batch_group_key(&self) -> Option<String> {
        self.preview
            .as_ref()
            .and_then(|p| p.batch_group_key.clone())
    }

    pub(crate) fn is_budget_hold(&self) -> bool {
        self.budget
            .as_ref()
            .is_some_and(|record| record.hold_id.is_some())
    }

    #[cfg(test)]
    pub(crate) fn target_for_test(&self) -> (&str, &str) {
        (&self.plugin, &self.method)
    }

    #[cfg(test)]
    pub(crate) fn held_arguments_for_test(&self) -> Option<&Value> {
        self.held.as_ref().map(|held| &held.arguments)
    }

    pub(crate) fn action_summary(&self) -> Option<String> {
        self.agent_tool
            .clone()
            .or_else(|| Some(format!("{}.{}", self.plugin, self.method)))
    }

    fn dedup_key(&self) -> Option<ApprovalDedupKey> {
        Some(ApprovalDedupKey {
            agent_id: self.agent_id.clone()?,
            plugin: self.plugin.clone(),
            method: self.method.clone(),
            args_hash: self.args_hash.clone()?,
        })
    }

    fn hold_id(&self) -> Option<&str> {
        self.budget
            .as_ref()
            .and_then(|record| record.hold_id.as_deref())
    }
}

impl fmt::Debug for Approval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Approval")
            .field("plugin", &self.plugin)
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

enum Keep {
    Write(String, String),
    Delete(String),
}

/// Keeps what each waiting call holds in the Keychain under its question's id, in the order
/// the questions change, on a thread of its own so the questions never wait on the Keychain.
#[derive(Default)]
pub(crate) struct Keeper {
    sender: Option<mpsc::Sender<Keep>>,
    kept: HashSet<String>,
}

impl Keeper {
    /// A keeper for a core with somewhere to keep its questions; none keeps nothing.
    pub(crate) fn new(keeps: bool) -> Self {
        if !keeps {
            return Self::default();
        }
        let (sender, keeps) = mpsc::channel::<Keep>();
        let started = std::thread::Builder::new()
            .name("sikemux-approvals".into())
            .spawn(move || {
                for keep in keeps {
                    let done = match &keep {
                        Keep::Write(id, held) => sikemux_keychain::write(SERVICE, id, held),
                        Keep::Delete(id) => sikemux_keychain::delete(SERVICE, id),
                    };
                    if let Err(error) = done {
                        eprintln!("sikemux core: an approval's call could not be kept: {error}");
                    }
                }
            });
        Self {
            sender: started.ok().map(|_| sender),
            kept: HashSet::new(),
        }
    }

    /// Reads back what an earlier run kept for the question `id`, saying whether the call can
    /// still be acted on.
    pub(crate) fn restore(&mut self, id: &str, approval: &mut Approval) -> bool {
        if self.sender.is_none() {
            if let Some(hold_id) = approval.hold_id() {
                tracker().locked().dropped_holds.insert(hold_id.to_owned());
            }
            return false;
        }
        let held = sikemux_keychain::read(SERVICE, id)
            .map_err(|error| error.to_string())
            .and_then(|kept| kept.ok_or_else(|| "nothing was kept".to_owned()))
            .and_then(|kept| {
                serde_json::from_str::<serde_json::Value>(&kept)
                    .and_then(serde_json::from_value::<Held>)
                    .map_err(|error| error.to_string())
            });
        match held {
            Ok(held) => {
                approval.held = Some(Arc::new(held));
                self.kept.insert(id.to_owned());
                let mut guard = tracker().locked();
                if let Some(hold_id) = approval.hold_id() {
                    guard.dropped_holds.remove(hold_id);
                }
                guard.open.insert(
                    id.to_owned(),
                    OpenApprovalMeta {
                        dedup_key: approval.dedup_key(),
                        hold_id: approval.hold_id().map(str::to_owned),
                    },
                );
                true
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: dropped approval {id}, whose call could not be read: {error}"
                );
                if let Some(hold_id) = approval.hold_id() {
                    tracker().locked().dropped_holds.insert(hold_id.to_owned());
                }
                self.forget(id);
                false
            }
        }
    }

    pub(crate) fn forget(&mut self, id: &str) {
        self.kept.remove(id);
        let mut guard = tracker().locked();
        if let Some(meta) = guard.open.remove(id) {
            if let Some(hold_id) = meta.hold_id {
                if !guard.settling_holds.contains(&hold_id) {
                    guard.dropped_holds.insert(hold_id);
                }
            }
        }
        drop(guard);
        if let Some(sender) = &self.sender {
            let _ = sender.send(Keep::Delete(id.to_owned()));
        }
    }

    /// Keeps the calls of the questions still waiting, and forgets the rest.
    pub(crate) fn keep<'a>(&mut self, waiting: impl Iterator<Item = (&'a str, &'a Approval)>) {
        let mut now = HashSet::new();
        let mut guard = tracker().locked();
        for (id, approval) in waiting {
            now.insert(id.to_owned());
            if let Some(hold_id) = approval.hold_id() {
                guard.dropped_holds.remove(hold_id);
            }
            guard.open.insert(
                id.to_owned(),
                OpenApprovalMeta {
                    dedup_key: approval.dedup_key(),
                    hold_id: approval.hold_id().map(str::to_owned),
                },
            );
            if let Some(sender) = &self.sender {
                let held = approval.held.as_deref();
                if let (false, Some(Ok(held))) =
                    (self.kept.contains(id), held.map(serde_json::to_string))
                {
                    let _ = sender.send(Keep::Write(id.to_owned(), held));
                }
            }
        }
        for gone in self.kept.difference(&now) {
            if let Some(meta) = guard.open.remove(gone) {
                if let Some(hold_id) = meta.hold_id {
                    if !guard.settling_holds.contains(&hold_id) {
                        guard.dropped_holds.insert(hold_id);
                    }
                }
            }
            if let Some(sender) = &self.sender {
                let _ = sender.send(Keep::Delete(gone.clone()));
            }
        }
        self.kept = now;
    }
}

fn budget_record_for(
    candidate: &OutboundCandidate,
    hold_id: Option<String>,
    agent_id: &str,
    project: &str,
) -> BudgetRecord {
    BudgetRecord {
        hold_id,
        plugin: candidate.plugin.clone(),
        tool: candidate.tool.clone(),
        scope: candidate.scope,
        target: candidate.target.clone(),
        agent_id: agent_id.to_owned(),
        project: project.to_owned(),
    }
}

/// Checks the call and puts it to the person, answering the agent that it waits on them.
pub(crate) async fn propose(
    core: &Arc<Core>,
    request: &HarnessRequest,
    gated: Gated,
    arguments: Value,
    caller: Caller,
    candidate: Option<&OutboundCandidate>,
    hold_info: Option<BudgetHoldInfo>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: gated.plugin.clone(),
        method: gated.method.clone(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical approval request is already sent to the person to approve. Stop here and end your turn without retrying: what they decide comes to you as a message."
        ));
    }
    let checked = plugins::call(core, &gated.plugin, &gated.check, arguments.clone())
        .await
        .map_err(|failure| plugins::explain(&failure))?;
    let proposal: Proposal = serde_json::from_value(checked).map_err(|error| {
        format!(
            "{} answered a check Sikemux cannot read: {error}",
            gated.plugin
        )
    })?;
    let does: Vec<Does> = proposal
        .choices
        .iter()
        .map(|offered| offered.does)
        .collect();
    let choices = proposal
        .choices
        .into_iter()
        .map(|offered| QuestionChoice {
            label: offered.label,
            detail: offered.detail,
            picture: None,
            recommended: false,
        })
        .collect();
    let (text, pending_hold, budget) = match (candidate, hold_info) {
        (Some(cand), Some(info)) => {
            let hold_id = uuid::Uuid::new_v4().simple().to_string();
            let hold = OutboundHold {
                id: hold_id.clone(),
                plugin: cand.plugin.clone(),
                tool: cand.tool.clone(),
                scope: cand.scope,
                target: cand.display_target.clone(),
                reason: info.reason.clone(),
                agent_id: agent_id.clone(),
                project: request.project.clone(),
                at: sikemux_process::clock::epoch_ms(),
                count_in_window: info.count,
                limit: info.limit,
            };
            (
                format!("{}\n\nOutbound budget hold: {}", proposal.text, info.reason),
                Some(hold),
                Some(budget_record_for(
                    cand,
                    Some(hold_id),
                    &agent_id,
                    &request.project,
                )),
            )
        }
        (Some(cand), None) => (
            proposal.text,
            None,
            Some(budget_record_for(cand, None, &agent_id, &request.project)),
        ),
        (None, _) => (proposal.text, None, None),
    };
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        &gated.plugin,
        &gated.method,
        None,
        &arguments,
    )?;
    let approval = Approval {
        plugin: gated.plugin,
        method: gated.method,
        direct: true,
        agent_tool: None,
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget,
        exact_call_token: Some(exact_call_token),
        tainted_egress: false,
        taint_sources: Vec::new(),
        preview: None,
        does,
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        proposal.header,
        text,
        choices,
        approval,
    )?;
    if let Some(hold) = pending_hold {
        core.attention().record_hold(hold);
        core.changed(What::View);
    }
    Ok(json!(
        "Sent to the person to approve. Stop here and end your turn without guessing: what they decide comes to you as a message."
    ))
}

pub(crate) struct BudgetHoldInfo {
    pub(crate) reason: String,
    pub(crate) count: u32,
    pub(crate) limit: u32,
}

/// Holds an outbound tool call that exceeded OutboundBudget and raises an immediate breakthrough ask.
pub(crate) fn propose_budget_hold(
    core: &Arc<Core>,
    request: &HarnessRequest,
    candidate: &OutboundCandidate,
    arguments: Value,
    caller: Caller,
    info: BudgetHoldInfo,
) -> Result<Value, String> {
    let BudgetHoldInfo {
        reason,
        count,
        limit,
    } = info;
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let (plugin, method, direct) = match plugins::direct_tool_call_target(core, &candidate.tool) {
        Some((plugin, method)) => (plugin, method, true),
        None => (candidate.plugin.clone(), candidate.tool.clone(), false),
    };
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: plugin.clone(),
        method: method.clone(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical approval request is already held by OutboundBudget and sent to the person to approve. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }
    let hold_id = uuid::Uuid::new_v4().simple().to_string();
    let hold = OutboundHold {
        id: hold_id.clone(),
        plugin: candidate.plugin.clone(),
        tool: candidate.tool.clone(),
        scope: candidate.scope,
        target: candidate.display_target.clone(),
        reason: reason.clone(),
        agent_id: agent_id.clone(),
        project: request.project.clone(),
        at: sikemux_process::clock::epoch_ms(),
        count_in_window: count,
        limit,
    };
    let header = format!("Outbound budget: {}", candidate.display_target);
    let text = format!("{reason}.\n\nPending action: {}", candidate.summary);
    let choices = vec![
        QuestionChoice {
            label: "Allow once".into(),
            detail: Some("Run this outbound send anyway".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Hold and do not send".into()),
            picture: None,
            recommended: false,
        },
    ];
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        &plugin,
        &method,
        Some(&candidate.tool),
        &arguments,
    )?;
    let approval = Approval {
        plugin,
        method,
        direct,
        agent_tool: Some(candidate.tool.clone()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget: Some(budget_record_for(
            candidate,
            Some(hold_id),
            &agent_id,
            &request.project,
        )),
        exact_call_token: Some(exact_call_token),
        tainted_egress: false,
        taint_sources: Vec::new(),
        preview: None,
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.attention().record_hold(hold);
    core.changed(What::View);
    Ok(json!(
        "Held by OutboundBudget and sent to the person to approve. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

fn extract_domain_from_email(addr: &str) -> Option<String> {
    let (_, domain) = addr.trim().rsplit_once('@')?;
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    (!domain.is_empty()).then_some(domain)
}

fn collect_internal_mail_scope(
    core: &Core,
    account: Option<&super::mail::auth::MailAccount>,
) -> (HashSet<String>, HashSet<String>) {
    let mut domains = HashSet::new();
    let mut addresses = HashSet::new();
    for server in core.servers().list() {
        let entry = server.entry();
        for raw_domain in &entry.allowed_domains {
            let domain = raw_domain
                .trim()
                .trim_start_matches('@')
                .to_ascii_lowercase();
            if !domain.is_empty() && !sikemux_accounts::discovery::is_consumer_email_domain(&domain)
            {
                domains.insert(domain);
            }
        }
        if let Some(acct) = server.account.shown() {
            if let Some(raw_email) = acct.email.as_deref() {
                let email = raw_email.trim().to_ascii_lowercase();
                if !email.is_empty() {
                    if let Some(domain) = extract_domain_from_email(&email) {
                        if !sikemux_accounts::discovery::is_consumer_email_domain(&domain) {
                            domains.insert(domain);
                        }
                    }
                    addresses.insert(email);
                }
            }
        }
    }
    if let Some(acct) = account {
        let is_org_account = matches!(
            acct.space_scope,
            super::mail::auth::MailSpaceScope::Org { .. }
        );
        for raw_addr in &acct.self_addresses {
            let addr = super::mail::mime::extract_email_address(raw_addr)
                .unwrap_or_else(|| raw_addr.trim().to_ascii_lowercase());
            if !addr.is_empty() {
                if is_org_account {
                    if let Some(domain) = extract_domain_from_email(&addr) {
                        if !sikemux_accounts::discovery::is_consumer_email_domain(&domain) {
                            domains.insert(domain);
                        }
                    }
                }
                addresses.insert(addr);
            }
        }
    }
    (domains, addresses)
}

pub(crate) fn classify_recipients(
    to: &[String],
    cc: &[String],
    bcc: &[String],
    internal_domains: &HashSet<String>,
    internal_addresses: &HashSet<String>,
) -> Vec<ApprovalRecipient> {
    let mut out = Vec::with_capacity(to.len() + cc.len() + bcc.len());
    let groups = [
        (ApprovalRecipientRole::To, to),
        (ApprovalRecipientRole::Cc, cc),
        (ApprovalRecipientRole::Bcc, bcc),
    ];
    for (role, list) in groups {
        for raw in list {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let extracted = super::mail::mime::extract_email_address(trimmed);
            let display = super::mail::mime::extract_display_name(trimmed);
            let (address, domain, scope) = if let Some(addr) = extracted {
                let domain = extract_domain_from_email(&addr);
                let scope = if internal_addresses.contains(&addr)
                    || domain
                        .as_deref()
                        .is_some_and(|d| internal_domains.contains(d))
                {
                    ApprovalRecipientScope::Internal
                } else if addr.contains('@') {
                    ApprovalRecipientScope::External
                } else {
                    ApprovalRecipientScope::Unknown
                };
                (addr, domain, scope)
            } else {
                let fallback = trimmed.to_ascii_lowercase();
                let scope = if fallback.contains('@') {
                    ApprovalRecipientScope::External
                } else {
                    ApprovalRecipientScope::Unknown
                };
                (fallback, None, scope)
            };
            out.push(ApprovalRecipient {
                address,
                display,
                domain,
                role,
                scope,
                member_name: None,
            });
        }
    }
    out
}

fn tainted_egress_warning(core: &Core, agent_id: &str) -> Option<ApprovalTaintedEgress> {
    let state = core.space().taint().state(agent_id);
    if !state.is_lethal_trifecta() && state.external_chat.is_none() && !state.read_untrusted {
        return None;
    }
    let reason = if state.is_lethal_trifecta() {
        "Session read both private data and untrusted external content.".to_owned()
    } else if let Some(ext) = &state.external_chat {
        format!(
            "Session received an external peer message from {}.",
            ext.peer_member
        )
    } else {
        "Session read untrusted external content before proposing this outbound action.".to_owned()
    };
    Some(ApprovalTaintedEgress {
        badge: "Tainted Egress: Verify Recipient & Body".to_owned(),
        reason,
        private_sources: state.private_sources,
        untrusted_sources: state.untrusted_sources,
    })
}

fn taint_flags_from_warning(warning: Option<&ApprovalTaintedEgress>) -> (bool, Vec<String>) {
    let Some(taint) = warning else {
        return (false, Vec::new());
    };
    let mut sources = taint.untrusted_sources.clone();
    for src in &taint.private_sources {
        if !sources.contains(src) {
            sources.push(src.clone());
        }
    }
    (true, sources)
}

fn format_byte_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn clip_body_preview(raw: &str, max_bytes: usize) -> (String, bool) {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.len() <= max_bytes {
        return (trimmed.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let mut clipped = trimmed.get(..end).unwrap_or("").trim_end().to_owned();
    clipped.push_str("\n...");
    (clipped, true)
}

fn extract_recipient_list(arguments: &Value, key: &str) -> Vec<String> {
    match arguments.get(key) {
        Some(Value::String(s)) => super::mail::mime::split_address_list(s),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .flat_map(super::mail::mime::split_address_list)
            .collect(),
        _ => Vec::new(),
    }
}

fn format_classified_recipients_line(
    label: &str,
    recipients: &[ApprovalRecipient],
    role: ApprovalRecipientRole,
) -> Option<String> {
    let entries: Vec<String> = recipients
        .iter()
        .filter(|r| r.role == role)
        .map(|r| {
            let tag = match r.scope {
                ApprovalRecipientScope::Internal => "internal",
                ApprovalRecipientScope::External => "external",
                ApprovalRecipientScope::Unknown => "unknown",
            };
            match &r.display {
                Some(name) => format!("{name} <{}> [{tag}]", r.address),
                None => format!("{} [{tag}]", r.address),
            }
        })
        .collect();
    (!entries.is_empty()).then(|| format!("{label}: {}", entries.join(", ")))
}

pub(crate) fn propose_external_publish(
    core: &Arc<Core>,
    request: &HarnessRequest,
    tool_name: &str,
    arguments: Value,
    caller: Caller,
    candidate: Option<&OutboundCandidate>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let (plugin, method, direct) = match plugins::direct_tool_call_target(core, tool_name) {
        Some((plugin, method)) => (plugin, method, true),
        None => {
            let plugin = tool_name
                .split_once('_')
                .map(|(prefix, _)| prefix)
                .unwrap_or("external")
                .to_owned();
            (plugin, tool_name.to_owned(), false)
        }
    };
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: plugin.clone(),
        method: method.clone(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical external publish request already requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }
    let header = format!("Confirm external publish: {tool_name}");
    let str_arg = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|key| {
            arguments
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
    };
    let target = str_arg(&["channel", "target", "url", "repo", "recipient"]);
    let subject = str_arg(&["subject", "title"]);
    let raw_body = str_arg(&["body", "text", "content", "message"]);
    let (body, body_truncated) = match raw_body.as_deref() {
        Some(raw) => {
            let (preview, truncated) = clip_body_preview(raw, MAX_APPROVAL_BODY_PREVIEW_BYTES);
            (Some(preview), truncated)
        }
        None => (None, false),
    };
    let (internal_domains, internal_addresses) = collect_internal_mail_scope(core, None);
    let recipients = classify_recipients(
        &extract_recipient_list(&arguments, "to"),
        &extract_recipient_list(&arguments, "cc"),
        &extract_recipient_list(&arguments, "bcc"),
        &internal_domains,
        &internal_addresses,
    );
    let tainted_egress = tainted_egress_warning(core, &agent_id);
    let editable_fields: Vec<String> = EXTERNAL_PUBLISH_EDITABLE_KEYS
        .iter()
        .filter(|key| arguments.get(**key).is_some_and(Value::is_string))
        .map(|key| (*key).to_owned())
        .collect();
    let preview = ApprovalPreview {
        kind: "external_publish".to_owned(),
        account: None,
        space_badge: None,
        target: target.clone(),
        subject: subject.clone(),
        body: body.clone(),
        body_truncated,
        recipients: recipients.clone(),
        attachments: Vec::new(),
        tainted_egress: tainted_egress.clone(),
        editable_fields,
        batch_group_key: Some(format!(
            "external:{tool_name}:{}:{}",
            request.project,
            target.as_deref().unwrap_or("")
        )),
    };

    let mut lines = vec![format!(
        "Agent wants to post, reply, or publish externally via `{tool_name}`."
    )];
    if let Some(taint) = &tainted_egress {
        lines.push(format!("Warning: {} — {}", taint.badge, taint.reason));
    }
    if let Some(t) = &target {
        lines.push(format!("Target: {t}"));
    }
    if let Some(line) =
        format_classified_recipients_line("To", &recipients, ApprovalRecipientRole::To)
    {
        lines.push(line);
    }
    if let Some(s) = &subject {
        lines.push(format!("Subject: {}", crate::text::one_line(s)));
    }
    if let Some(b) = &body {
        lines.push(format!("\n{b}"));
    } else {
        let pretty = serde_json::to_string_pretty(&arguments).unwrap_or_default();
        let (fallback, _) = clip_body_preview(&pretty, MAX_APPROVAL_BODY_PREVIEW_BYTES);
        lines.push(format!("\n{fallback}"));
    }
    let text = lines.join("\n");
    let choices = vec![
        QuestionChoice {
            label: "Approve".into(),
            detail: Some("Run this external publish action".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Do not publish externally".into()),
            picture: None,
            recommended: false,
        },
    ];
    let budget = candidate.map(|cand| budget_record_for(cand, None, &agent_id, &request.project));
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        &plugin,
        &method,
        Some(tool_name),
        &arguments,
    )?;
    let (is_tainted_egress, taint_sources) = taint_flags_from_warning(tainted_egress.as_ref());
    let approval = Approval {
        plugin,
        method,
        direct,
        agent_tool: Some(tool_name.to_owned()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget,
        exact_call_token: Some(exact_call_token),
        tainted_egress: is_tainted_egress,
        taint_sources,
        preview: Some(preview),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "External publish requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// Non-bypassable draft-first confirmation for `mail_send` (always asked even in YOLO mode).
/// Displays the opaque account alias and Space scope badge instead of exposing raw account email
/// PII, and surfaces full resolved draft recipients (internal vs external), subject, body, and
/// attachment metadata.
#[allow(clippy::too_many_arguments)]
pub(crate) fn propose_mail_send(
    core: &Arc<Core>,
    request: &HarnessRequest,
    account_alias: &str,
    space_badge: &str,
    arguments: Value,
    caller: Caller,
    candidate: Option<&OutboundCandidate>,
    account: Option<&super::mail::auth::MailAccount>,
    resolved_draft: Option<&super::mail::ResolvedMailDraft>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "mail".to_owned(),
        method: "mail.send".to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical mail_send request already requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }

    let draft_id = arguments
        .get("draftId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Fail closed if raw proposal recipient arrays contain multi-mailbox or malformed entries.
    for key in ["to", "cc", "bcc"] {
        if let Some(Value::Array(arr)) = arguments.get(key) {
            let raw_entries: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            validate_mail_recipient_entries(key, &raw_entries)?;
        }
    }

    let inline_to = extract_recipient_list(&arguments, "to");
    let inline_cc = extract_recipient_list(&arguments, "cc");
    let inline_bcc = extract_recipient_list(&arguments, "bcc");
    validate_mail_recipient_entries("to", &inline_to)?;
    validate_mail_recipient_entries("cc", &inline_cc)?;
    validate_mail_recipient_entries("bcc", &inline_bcc)?;
    let inline_subject = arguments
        .get("subject")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let inline_body = arguments
        .get("body")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let inline_html = arguments
        .get("html")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let to = if !inline_to.is_empty() {
        inline_to
    } else {
        resolved_draft.map(|d| d.to.clone()).unwrap_or_default()
    };
    let cc = if !inline_cc.is_empty() {
        inline_cc
    } else {
        resolved_draft.map(|d| d.cc.clone()).unwrap_or_default()
    };
    let bcc = if !inline_bcc.is_empty() {
        inline_bcc
    } else {
        resolved_draft.map(|d| d.bcc.clone()).unwrap_or_default()
    };
    let subject = inline_subject
        .map(str::to_owned)
        .or_else(|| {
            resolved_draft
                .map(|d| d.subject.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    let full_body = inline_body
        .map(str::to_owned)
        .or_else(|| inline_html.map(super::mail::sanitize::sanitize_html_to_text))
        .or_else(|| {
            resolved_draft
                .map(|d| d.body.clone())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default();

    let mut attachment_entries: Vec<(ApprovalAttachment, Option<String>)> = resolved_draft
        .map(|d| {
            d.attachments
                .iter()
                .map(|att| {
                    (
                        ApprovalAttachment {
                            filename: att.filename.clone(),
                            content_type: (!att.mime_type.is_empty())
                                .then(|| att.mime_type.clone()),
                            size_bytes: Some(att.size as u64),
                        },
                        None,
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if attachment_entries.is_empty() {
        if let Some(arr) = arguments.get("attachments").and_then(Value::as_array) {
            for item in arr {
                let raw_name = item
                    .as_str()
                    .or_else(|| item.get("filename").and_then(Value::as_str))
                    .or_else(|| item.get("name").and_then(Value::as_str))
                    .or_else(|| item.get("path").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(raw) = raw_name else {
                    continue;
                };
                let base = std::path::Path::new(raw)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(raw);
                if base.is_empty() {
                    continue;
                }
                let obj = item.as_object();
                let short_hash = obj
                    .and_then(|o| o.get("sha256"))
                    .and_then(Value::as_str)
                    .and_then(|h| h.get(..8))
                    .filter(|h| !h.is_empty())
                    .map(str::to_owned);
                attachment_entries.push((
                    ApprovalAttachment {
                        filename: base.to_owned(),
                        content_type: obj
                            .and_then(|o| {
                                o.get("mimeType")
                                    .or_else(|| o.get("contentType"))
                                    .or_else(|| o.get("content_type"))
                            })
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        size_bytes: obj
                            .and_then(|o| {
                                o.get("sizeBytes")
                                    .or_else(|| o.get("size_bytes"))
                                    .or_else(|| o.get("size"))
                            })
                            .and_then(Value::as_u64),
                    },
                    short_hash,
                ));
            }
        }
    }

    let (internal_domains, internal_addresses) = collect_internal_mail_scope(core, account);
    let recipients = classify_recipients(&to, &cc, &bcc, &internal_domains, &internal_addresses);
    let tainted_egress = tainted_egress_warning(core, &agent_id);
    let (body_preview, body_truncated) = if full_body.trim().is_empty() {
        (None, false)
    } else {
        let (preview_str, truncated) =
            clip_body_preview(&full_body, MAX_APPROVAL_BODY_PREVIEW_BYTES);
        (Some(preview_str), truncated)
    };

    let resolved_base = resolved_draft.map(|d| {
        let mut base = serde_json::Map::new();
        if !d.to.is_empty() {
            base.insert("to".to_owned(), json!(d.to));
        }
        if !d.cc.is_empty() {
            base.insert("cc".to_owned(), json!(d.cc));
        }
        if !d.bcc.is_empty() {
            base.insert("bcc".to_owned(), json!(d.bcc));
        }
        if !d.subject.trim().is_empty() {
            base.insert("subject".to_owned(), json!(d.subject));
        }
        if !d.body.trim().is_empty() {
            base.insert("body".to_owned(), json!(d.body));
        }
        if let Some(tid) = &d.thread_id {
            base.insert("threadId".to_owned(), json!(tid));
        }
        if let Some(reply) = &d.in_reply_to {
            base.insert("inReplyTo".to_owned(), json!(reply));
        }
        if let Some(refs) = &d.references {
            base.insert("references".to_owned(), json!(refs));
        }
        Value::Object(base)
    });

    let (is_tainted_egress, taint_sources) = taint_flags_from_warning(tainted_egress.as_ref());

    let mut lines = Vec::new();
    if let Some(taint) = &tainted_egress {
        lines.push(format!("Warning: {} — {}", taint.badge, taint.reason));
        if !taint_sources.is_empty() {
            lines.push(format!(
                "Taint sources: {}",
                crate::text::clipped(&taint_sources.join(", "), 180)
            ));
        }
    }
    lines.push(format!("Account: {account_alias} [{space_badge}]"));
    if let Some(line) =
        format_classified_recipients_line("To", &recipients, ApprovalRecipientRole::To)
    {
        lines.push(line);
    }
    if let Some(line) =
        format_classified_recipients_line("Cc", &recipients, ApprovalRecipientRole::Cc)
    {
        lines.push(line);
    }
    if let Some(line) =
        format_classified_recipients_line("Bcc", &recipients, ApprovalRecipientRole::Bcc)
    {
        lines.push(line);
    }
    if !subject.is_empty() {
        lines.push(format!("Subject: {}", crate::text::one_line(&subject)));
    }
    if !attachment_entries.is_empty() {
        let formatted: Vec<String> = attachment_entries
            .iter()
            .map(|(att, hash)| match (att.size_bytes, hash.as_deref()) {
                (Some(sz), Some(h)) => {
                    format!("{} ({}, sha256:{h})", att.filename, format_byte_size(sz))
                }
                (Some(sz), None) => format!("{} ({})", att.filename, format_byte_size(sz)),
                (None, Some(h)) => format!("{} (sha256:{h})", att.filename),
                (None, None) => att.filename.clone(),
            })
            .collect();
        lines.push(format!("Attachments: {}", formatted.join(", ")));
    }
    let attachments: Vec<ApprovalAttachment> =
        attachment_entries.into_iter().map(|(att, _)| att).collect();
    if let Some(preview_body) = &body_preview {
        lines.push(format!("\n{preview_body}"));
    }
    if draft_id.is_some() && resolved_draft.is_none() {
        lines.push(
            "Saved draft contents could not be fetched from the mail provider; review before sending."
                .to_owned(),
        );
    }

    // Disable inline editing on provider drafts that failed resolution (no `to`/body base),
    // carry server-side attachments (replacing the draft payload would drop those attachments),
    // or belong to Microsoft Graph (where draft edits are not supported yet).
    let is_ms_graph = account.is_some_and(|a| {
        matches!(
            a.backend,
            super::mail::auth::MailBackend::MicrosoftGraph { .. }
        )
    });
    let draft_editable = match draft_id {
        None => true,
        Some(_) => {
            !is_ms_graph
                && resolved_draft.is_some_and(|d| d.attachments.is_empty() && !d.to.is_empty())
        }
    };
    let editable_fields = if draft_editable {
        vec![
            "subject".to_owned(),
            "body".to_owned(),
            "to".to_owned(),
            "cc".to_owned(),
            "bcc".to_owned(),
        ]
    } else {
        Vec::new()
    };

    let account_batch_key = account
        .map(|a| a.id.as_str())
        .or_else(|| arguments.get("account").and_then(Value::as_str))
        .unwrap_or(account_alias);
    let preview = ApprovalPreview {
        kind: "mail".to_owned(),
        account: Some(account_alias.to_owned()),
        space_badge: Some(space_badge.to_owned()),
        target: None,
        subject: (!subject.is_empty()).then_some(subject),
        body: body_preview,
        body_truncated,
        recipients,
        attachments,
        tainted_egress,
        editable_fields,
        batch_group_key: Some(format!(
            "mail:mail.send:{}:{space_badge}:{account_batch_key}",
            request.project
        )),
    };

    let header = if is_tainted_egress {
        "Tainted Egress: Verify Recipient & Body".to_owned()
    } else {
        format!("Confirm send email ({account_alias})")
    };
    let text = lines.join("\n");
    let choices = vec![
        QuestionChoice {
            label: "Send email".into(),
            detail: Some("Send this message now".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Cancel".into(),
            detail: Some("Keep as draft / do not send".into()),
            picture: None,
            recommended: false,
        },
    ];
    let budget = candidate.map(|cand| budget_record_for(cand, None, &agent_id, &request.project));
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        "mail",
        "mail.send",
        Some("mail_send"),
        &arguments,
    )?;
    let approval = Approval {
        plugin: "mail".to_owned(),
        method: "mail.send".to_owned(),
        direct: false,
        agent_tool: Some("mail_send".to_owned()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget,
        exact_call_token: Some(exact_call_token),
        tainted_egress: is_tainted_egress,
        taint_sources,
        preview: Some(preview),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "Sending email requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// Non-bypassable confirmation for `microsoft_calendar_create` (always asked even in YOLO mode).
/// Exchange automatically emails invites to external attendees, so calendar creation requires
/// explicit human confirmation with exact-call token binding.
pub(crate) fn propose_microsoft_calendar_create(
    core: &Arc<Core>,
    request: &HarnessRequest,
    account_alias: &str,
    space_badge: &str,
    arguments: Value,
    caller: Caller,
    candidate: Option<&OutboundCandidate>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "microsoft".to_owned(),
        method: "microsoft.calendar.create".to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical microsoft_calendar_create request already requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }

    let subject = arguments
        .get("subject")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let start = arguments
        .get("start")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let end = arguments
        .get("end")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let time_zone = arguments
        .get("timeZone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("UTC");
    let location = arguments
        .get("location")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let body = arguments
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_online = arguments
        .get("isOnlineMeeting")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let attendees = match arguments.get("attendees") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Some(Value::Array(arr)) => {
            let items: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            (!items.is_empty()).then(|| items.join(", "))
        }
        _ => None,
    };

    let mut lines = vec![format!("Account: {account_alias} [{space_badge}]")];
    if let Some(subj) = subject {
        lines.push(format!(
            "Subject: {}",
            crate::text::clipped(&crate::text::one_line(subj), 160)
        ));
    }
    if let (Some(s), Some(e)) = (start, end) {
        lines.push(format!("When: {s} -> {e} ({time_zone})"));
    }
    if let Some(loc) = location {
        lines.push(format!(
            "Location: {}",
            crate::text::clipped(&crate::text::one_line(loc), 160)
        ));
    }
    if let Some(att) = attendees {
        lines.push(format!("Attendees: {}", crate::text::clipped(&att, 200)));
    }
    if is_online {
        lines.push("Online meeting: yes".to_owned());
    }
    if let Some(text) = body {
        lines.push(format!(
            "\n{}",
            crate::text::clipped(&crate::text::one_line(text), 260)
        ));
    }

    let header = format!("Confirm calendar event ({account_alias})");
    let text = lines.join("\n");
    let choices = vec![
        QuestionChoice {
            label: "Create event".into(),
            detail: Some("Create this calendar event and send any invites".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Cancel".into(),
            detail: Some("Do not create this event".into()),
            picture: None,
            recommended: false,
        },
    ];
    let budget = candidate.map(|cand| budget_record_for(cand, None, &agent_id, &request.project));
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        "microsoft",
        "microsoft.calendar.create",
        Some("microsoft_calendar_create"),
        &arguments,
    )?;
    let approval = Approval {
        plugin: "microsoft".to_owned(),
        method: "microsoft.calendar.create".to_owned(),
        direct: false,
        agent_tool: Some("microsoft_calendar_create".to_owned()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget,
        exact_call_token: Some(exact_call_token),
        preview: None,
        tainted_egress: false,
        taint_sources: Vec::new(),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "Creating a Microsoft Calendar event requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// Non-bypassable confirmation for `external_request_create` (always asked even in YOLO mode).
/// Redacts any passcode value so secrets never appear in the approval card or chat feed.
pub(crate) fn propose_external_request(
    core: &Arc<Core>,
    request: &HarnessRequest,
    arguments: Value,
    caller: Caller,
    candidate: Option<&OutboundCandidate>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "external_request".to_owned(),
        method: "request.create".to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical external_request_create call already requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }

    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("External approval link");
    let recipient = arguments
        .get("recipientLabel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sender = arguments
        .get("senderLabel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let policy = arguments
        .get("responsePolicy")
        .and_then(Value::as_str)
        .unwrap_or("single_use");
    let actions: Vec<&str> = arguments
        .get("allowedActions")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_else(|| vec!["approve", "request_changes", "upload", "forward"]);
    let has_passcode = arguments
        .get("passcode")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let ttl_seconds = arguments
        .get("ttlSeconds")
        .and_then(Value::as_i64)
        .unwrap_or(7 * 24 * 60 * 60);
    let work_id = arguments.get("work").and_then(Value::as_u64);
    let page_id = arguments
        .get("pageId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut lines = vec![format!(
        "Title: {}",
        crate::text::clipped(&crate::text::one_line(title), 140)
    )];
    if let Some(to) = recipient {
        lines.push(format!(
            "Recipient: {}",
            crate::text::clipped(&crate::text::one_line(to), 120)
        ));
    }
    if let Some(from) = sender {
        lines.push(format!(
            "Shown as from: {}",
            crate::text::clipped(&crate::text::one_line(from), 120)
        ));
    }
    lines.push(format!("Actions: {}", actions.join(", ")));
    lines.push(format!(
        "Policy: {policy} | Expires in: {}h | Passcode: {}",
        (ttl_seconds / 3600).max(1),
        if has_passcode { "enabled" } else { "none" }
    ));
    if let Some(pid) = page_id {
        lines.push(format!("Attached E2EE page: {pid}"));
    }
    if let Some(wid) = work_id {
        lines.push(format!("Tracks external wait on Work #{wid}"));
    }
    if let Some(question) = arguments
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!(
            "Question: {}",
            crate::text::clipped(&crate::text::one_line(question), 200)
        ));
    }
    if let Some(summary) = arguments
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!(
            "\n{}",
            crate::text::clipped(&crate::text::one_line(summary), 260)
        ));
    }

    let header = "Confirm external magic approval link".to_owned();
    let text = lines.join("\n");
    let choices = vec![
        QuestionChoice {
            label: "Create link".into(),
            detail: Some("Mint the scoped /r/<token> external approval link now".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Cancel".into(),
            detail: Some("Do not create an external link".into()),
            picture: None,
            recommended: false,
        },
    ];
    let budget = candidate.map(|cand| budget_record_for(cand, None, &agent_id, &request.project));
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        "external_request",
        "request.create",
        Some("external_request_create"),
        &arguments,
    )?;
    let preview_body = arguments
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| clip_body_preview(s, MAX_APPROVAL_BODY_PREVIEW_BYTES));
    let (body, body_truncated) = match preview_body {
        Some((clipped, truncated)) => (Some(clipped), truncated),
        None => (None, false),
    };
    let tainted_egress = tainted_egress_warning(core, &agent_id);
    let (is_tainted_egress, taint_sources) = taint_flags_from_warning(tainted_egress.as_ref());
    let preview = ApprovalPreview {
        kind: "external_request".to_owned(),
        account: sender.map(str::to_owned),
        space_badge: None,
        target: Some("External magic approval link".to_owned()),
        subject: Some(title.to_owned()),
        body,
        body_truncated,
        recipients: recipient
            .map(|label| {
                vec![ApprovalRecipient {
                    address: label.to_owned(),
                    display: Some(label.to_owned()),
                    domain: None,
                    role: ApprovalRecipientRole::To,
                    scope: ApprovalRecipientScope::External,
                    member_name: None,
                }]
            })
            .unwrap_or_default(),
        attachments: Vec::new(),
        tainted_egress,
        editable_fields: Vec::new(),
        batch_group_key: None,
    };
    let approval = Approval {
        plugin: "external_request".to_owned(),
        method: "request.create".to_owned(),
        direct: false,
        agent_tool: Some("external_request_create".to_owned()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget,
        exact_call_token: Some(exact_call_token),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
        tainted_egress: is_tainted_egress,
        taint_sources,
        preview: Some(preview),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "Creating an external magic approval link requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// Blocking human approval card for Tier 2 (bulk local / merge / connect_org) and Tier 3
/// (shared org catalog write) `project.apply` plans.
#[allow(clippy::too_many_arguments)]
pub(crate) fn propose_project_apply(
    core: &Arc<Core>,
    request: &HarnessRequest,
    space_badge: &str,
    tier: u8,
    summary: &str,
    diff_lines: &[String],
    arguments: Value,
    caller: Caller,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "project".to_owned(),
        method: "project.apply".to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical project plan approval request is already open for the person. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }

    let tier_label = if tier >= 3 {
        "Shared Org Change (broadcasts to org members)"
    } else {
        "Local Structural / Bulk Change"
    };
    let mut lines = vec![
        format!("Scope: {space_badge}"),
        format!("Risk: Tier {tier} — {tier_label}"),
        format!(
            "Summary: {}",
            crate::text::clipped(&crate::text::one_line(summary), 180)
        ),
    ];
    for (idx, line) in diff_lines.iter().take(12).enumerate() {
        lines.push(format!(
            "{}. {}",
            idx + 1,
            crate::text::clipped(&crate::text::one_line(line), 180)
        ));
    }
    if diff_lines.len() > 12 {
        lines.push(format!(
            "... and {} more operation(s).",
            diff_lines.len() - 12
        ));
    }

    let header = if tier >= 3 {
        format!("Approve org project plan ({})", diff_lines.len())
    } else {
        format!("Approve project plan ({})", diff_lines.len())
    };
    let text = lines.join("\n");
    let choices = vec![
        QuestionChoice {
            label: "Apply plan".into(),
            detail: Some(if tier >= 3 {
                "Apply these changes to the shared org catalog now".into()
            } else {
                "Apply these workspace project changes now".into()
            }),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Do not apply any changes".into()),
            picture: None,
            recommended: false,
        },
    ];

    let (body, body_truncated) = if diff_lines.is_empty() {
        (None, false)
    } else {
        let (preview_str, truncated) =
            clip_body_preview(&diff_lines.join("\n"), MAX_APPROVAL_BODY_PREVIEW_BYTES);
        (Some(preview_str), truncated)
    };
    let tainted_egress = tainted_egress_warning(core, &agent_id);
    let (is_tainted_egress, taint_sources) = taint_flags_from_warning(tainted_egress.as_ref());
    let preview = ApprovalPreview {
        kind: "project_apply".to_owned(),
        account: None,
        space_badge: Some(space_badge.to_owned()),
        target: None,
        subject: (!summary.trim().is_empty()).then(|| summary.trim().to_owned()),
        body,
        body_truncated,
        recipients: Vec::new(),
        attachments: Vec::new(),
        tainted_egress,
        editable_fields: Vec::new(),
        batch_group_key: Some(format!(
            "project:project.apply:t{tier}:{space_badge}:{}",
            request.project
        )),
    };
    let exact_call_token = issue_exact_call_token(
        core,
        &agent_id,
        "project",
        "project.apply",
        Some("project_apply"),
        &arguments,
    )?;
    let approval = Approval {
        plugin: "project".to_owned(),
        method: "project.apply".to_owned(),
        direct: false,
        agent_tool: Some("project_apply".to_owned()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget: None,
        exact_call_token: Some(exact_call_token),
        tainted_egress: is_tainted_egress,
        taint_sources,
        preview: Some(preview),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "This project plan requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// Blocking human approval card for Tier B `org.apply` and `org.project.access` plans.
#[allow(clippy::too_many_arguments)]
pub(crate) fn propose_org_apply(
    core: &Arc<Core>,
    request: &HarnessRequest,
    method: &str,
    agent_tool: &str,
    scope_badge: &str,
    summary: &str,
    seat_delta: i64,
    diff_lines: &[String],
    warnings: &[String],
    arguments: Value,
    caller: Caller,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "org".to_owned(),
        method: method.to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "An identical org plan approval request is already open for the person. Stop here and end your turn without retrying: their decision comes to you as a message."
        ));
    }

    let mut lines = vec![
        format!("Scope: {scope_badge}"),
        "Risk: Tier B — Org Governance Approval".to_owned(),
        format!(
            "Summary: {}",
            crate::text::clipped(&crate::text::one_line(summary), 180)
        ),
    ];
    if seat_delta != 0 {
        let sign = if seat_delta > 0 { "+" } else { "" };
        lines.push(format!("Seat impact: {sign}{seat_delta} seat(s)"));
    }
    for warning in warnings.iter().take(6) {
        lines.push(format!(
            "Warning: {}",
            crate::text::clipped(&crate::text::one_line(warning), 180)
        ));
    }
    for (idx, line) in diff_lines.iter().take(12).enumerate() {
        lines.push(format!(
            "{}. {}",
            idx + 1,
            crate::text::clipped(&crate::text::one_line(line), 180)
        ));
    }
    if diff_lines.len() > 12 {
        lines.push(format!(
            "... and {} more operation(s).",
            diff_lines.len() - 12
        ));
    }

    let header = format!("Approve org change plan ({})", diff_lines.len());
    let text = lines.join("\n");
    let choices = vec![
        QuestionChoice {
            label: "Apply plan".into(),
            detail: Some("Apply these organization changes now".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Do not apply any changes".into()),
            picture: None,
            recommended: false,
        },
    ];

    let (body, body_truncated) = if diff_lines.is_empty() {
        (None, false)
    } else {
        let (preview_str, truncated) =
            clip_body_preview(&diff_lines.join("\n"), MAX_APPROVAL_BODY_PREVIEW_BYTES);
        (Some(preview_str), truncated)
    };
    let tainted_egress = tainted_egress_warning(core, &agent_id);
    let (is_tainted_egress, taint_sources) = taint_flags_from_warning(tainted_egress.as_ref());
    let preview = ApprovalPreview {
        kind: "org_apply".to_owned(),
        account: None,
        space_badge: Some(scope_badge.to_owned()),
        target: None,
        subject: (!summary.trim().is_empty()).then(|| summary.trim().to_owned()),
        body,
        body_truncated,
        recipients: Vec::new(),
        attachments: Vec::new(),
        tainted_egress,
        editable_fields: Vec::new(),
        batch_group_key: Some(format!("org:{method}:{scope_badge}:{}", request.project)),
    };
    let exact_call_token =
        issue_exact_call_token(core, &agent_id, "org", method, Some(agent_tool), &arguments)?;
    let approval = Approval {
        plugin: "org".to_owned(),
        method: method.to_owned(),
        direct: false,
        agent_tool: Some(agent_tool.to_owned()),
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget: None,
        exact_call_token: Some(exact_call_token),
        tainted_egress: is_tainted_egress,
        taint_sources,
        preview: Some(preview),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller,
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "This org change plan requires the person's confirmation (Tier B) and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// A push or land waiting on the person: the call, and the commit its card showed.
#[derive(Serialize, Deserialize)]
struct HeldPush {
    project: String,
    params: Value,
    head: String,
}

impl HeldPush {
    fn request(&self, agent_id: &str) -> HarnessRequest {
        HarnessRequest {
            id: uuid::Uuid::new_v4().to_string(),
            project: self.project.clone(),
            agent_id: Some(agent_id.to_owned()),
            method: "git.commit".to_owned(),
            params: self.params.clone(),
        }
    }
}

/// Puts a `git_commit` push or land Auto Mode left to the person on an approval card. What the
/// call commits or syncs needs no approval, so that is done first and the card shows the result.
pub(crate) async fn propose_push(
    core: &Arc<Core>,
    request: HarnessRequest,
    why: &str,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let mut first = request.clone();
    let mut params = request.params.clone();
    if let Some(map) = first.params.as_object_mut() {
        map.retain(|name, _| !matches!(name.as_str(), "push" | "land" | "force"));
    }
    if let Some(map) = params.as_object_mut() {
        map.retain(|name, _| !matches!(name.as_str(), "message" | "sync"));
    }
    let flag = |name: &str| request.params.get(name).and_then(Value::as_bool) == Some(true);
    let commits = request.params.get("message").is_some_and(Value::is_string);
    let done = match commits || flag("sync") {
        true => Some(super::harness::dispatch_within(core, first).await?),
        false => None,
    };

    let mut held = HeldPush {
        project: request.project.clone(),
        params,
        head: String::new(),
    };
    let going = match (
        commit::outgoing(core, &held.request(&agent_id)).await,
        &done,
    ) {
        (Ok(going), _) => going,
        (Err(why), Some(done)) => return Ok(json!({ "done": done, "notSent": why })),
        (Err(why), None) => return Err(why),
    };
    held.head.clone_from(&going.head);
    let arguments = serde_json::to_value(&held).map_err(|error| error.to_string())?;
    let answer = |note: &str| match &done {
        Some(done) => json!({ "done": done, "waiting": note }),
        None => json!(note),
    };
    let args_hash = hash_arguments(&arguments);
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "git".to_owned(),
        method: "git.commit".to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(answer(
            "This push is already sent to the person to approve. Stop here and end your turn without retrying: what they decide comes to you as a message.",
        ));
    }

    let (header, label) = match (flag("force"), flag("land"), flag("push")) {
        (true, _, _) => (
            format!("Force-push {} to origin?", going.branch),
            "Force-push",
        ),
        (_, true, true) => (
            format!("Land {} and push it?", going.branch),
            "Land and push",
        ),
        (_, true, false) => (format!("Land {}?", going.branch), "Land"),
        _ => (format!("Push {} to origin?", going.branch), "Push"),
    };
    let mut lines = vec![format!("From {}", going.checkout.display())];
    if !going.commits.is_empty() {
        lines.push("\nNot on origin yet:".to_owned());
    }
    lines.extend(
        (going.commits.iter().take(MAX_PUSH_COMMITS))
            .map(|commit| format!("- {}", crate::text::clipped(commit, 160))),
    );
    if let Some(more @ 1..) = going.commits.len().checked_sub(MAX_PUSH_COMMITS) {
        lines.push(format!("- and {more} more"));
    }
    lines.push(format!("\nAuto Mode left this to you: {why}"));
    let choices = vec![
        QuestionChoice {
            label: label.into(),
            detail: Some("Just this once".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Leave them on this computer".into()),
            picture: None,
            recommended: false,
        },
    ];
    let exact_call_token =
        issue_exact_call_token(core, &agent_id, "git", "git.commit", None, &arguments)?;
    let approval = Approval {
        plugin: "git".to_owned(),
        method: "git.commit".to_owned(),
        direct: true,
        agent_tool: None,
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget: None,
        exact_call_token: Some(exact_call_token),
        tainted_egress: false,
        taint_sources: Vec::new(),
        preview: None,
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller: plugins::caller_of(core, &request),
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        lines.join("\n"),
        choices,
        approval,
    )?;
    Ok(answer(
        "Sent to the person to approve. Stop here and end your turn without retrying or asking them again: what they decide comes to you as a message.",
    ))
}

/// Puts an `agent_spawn` Auto Mode left to the person on an approval card, which starts the
/// worker exactly as the agent asked for it.
pub(crate) fn propose_spawn(
    core: &Arc<Core>,
    request: &HarnessRequest,
    why: &str,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let arguments = serde_json::to_value(request).map_err(|error| error.to_string())?;
    // The request's own id is new on every try, so it does not tell two calls apart.
    let args_hash = hash_arguments(&json!({
        "project": request.project,
        "params": request.params,
    }));
    let dedup_key = ApprovalDedupKey {
        agent_id: agent_id.clone(),
        plugin: "agent".to_owned(),
        method: "agent.spawn".to_owned(),
        args_hash: args_hash.clone(),
    };
    if has_duplicate_open_approval(core, &dedup_key) {
        return Ok(json!(
            "This worker is already sent to the person to approve. Stop here and end your turn without retrying: what they decide comes to you as a message."
        ));
    }
    let text_of = |name: &str| {
        request
            .params
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let title = crate::text::clipped(
        &crate::text::one_line(text_of("title").unwrap_or("a worker")),
        80,
    );
    let cli = crate::text::clipped(
        &crate::text::one_line(text_of("cli").unwrap_or("a helper")),
        40,
    );
    let brief = crate::text::one_line(text_of("prompt").unwrap_or_default());
    let mut details = Vec::new();
    for (label, key) in [
        ("Host", "host"),
        ("Mode", "mode"),
        ("Project", "project"),
        ("Repo", "repo"),
    ] {
        if let Some(value) = text_of(key) {
            details.push(format!(
                "- {label}: {}",
                crate::text::clipped(&crate::text::one_line(value), 120)
            ));
        }
    }
    match (text_of("checkout"), text_of("branch")) {
        (Some(checkout), Some(branch)) => details.push(format!(
            "- Checkout: {} (branch {})",
            crate::text::clipped(&crate::text::one_line(checkout), 40),
            crate::text::clipped(&crate::text::one_line(branch), 120),
        )),
        (Some(checkout), None) => details.push(format!(
            "- Checkout: {}",
            crate::text::clipped(&crate::text::one_line(checkout), 40),
        )),
        (None, Some(branch)) => details.push(format!(
            "- Branch: {}",
            crate::text::clipped(&crate::text::one_line(branch), 120),
        )),
        (None, None) => {}
    }
    if let Some(resume) = text_of("resume") {
        details.push(format!(
            "- Resume: {}",
            crate::text::clipped(&crate::text::one_line(resume), 120)
        ));
    }
    let mut sections = vec![format!("Start {cli} on \"{title}\".")];
    if !details.is_empty() {
        sections.push(details.join("\n"));
    }
    sections.push(format!("Its brief: {}", crate::text::clipped(&brief, 400)));
    sections.push(format!("Auto Mode left this to you: {why}"));
    let text = sections.join("\n\n");
    let choices = vec![
        QuestionChoice {
            label: "Start it".into(),
            detail: Some("Just this once, with this brief".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Start nothing".into()),
            picture: None,
            recommended: false,
        },
    ];
    let exact_call_token =
        issue_exact_call_token(core, &agent_id, "agent", "agent.spawn", None, &arguments)?;
    let approval = Approval {
        plugin: "agent".to_owned(),
        method: "agent.spawn".to_owned(),
        direct: true,
        agent_tool: None,
        agent_id: Some(agent_id.clone()),
        args_hash: Some(args_hash),
        budget: None,
        exact_call_token: Some(exact_call_token),
        tainted_egress: false,
        taint_sources: Vec::new(),
        preview: None,
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held {
            arguments,
            caller: plugins::caller_of(core, request),
            resolved_base: None,
        })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        format!("Start {title}?"),
        text,
        choices,
        approval,
    )?;
    Ok(json!(
        "Sent to the person to approve; nothing is started yet. Stop here and end your turn without retrying or asking them again: once they approve, Sikemux starts it itself, and what they decide comes to you as a message."
    ))
}

/// Starts the worker the person approved. A failure is told to the agent, as the approval is
/// spent and the card cannot be answered again.
async fn spawn_approved(core: &Arc<Core>, held: &Value) -> Result<Value, String> {
    let request: HarnessRequest =
        serde_json::from_value(held.clone()).map_err(|error| error.to_string())?;
    Ok(super::harness::spawn_approved(core, &request)
        .await
        .unwrap_or_else(|why| json!(format!("But it did not start: {why}"))))
}

/// Makes the push or land the person approved, unless the checkout moved on since. A failure is
/// told to the agent, as the approval is spent and the card cannot be answered again.
async fn push_approved(core: &Arc<Core>, agent_id: &str, held: &Value) -> Result<Value, String> {
    let held: HeldPush = serde_json::from_value(held.clone()).map_err(|error| error.to_string())?;
    let request = held.request(agent_id);
    let unchanged = commit::outgoing(core, &request)
        .await
        .is_ok_and(|now| now.head == held.head);
    if !unchanged {
        return Ok(json!(
            "But nothing was sent, as the checkout's commits changed since they were asked. Call git_commit again to ask about what it holds now."
        ));
    }
    Ok(commit::call(core, &request)
        .await
        .unwrap_or_else(|why| json!(format!("But it did not go through: {why}"))))
}

const RESULT_PRIORITY_KEYS: &[&str] = &[
    "ok",
    "failedStep",
    "error",
    "appliedCount",
    "totalSteps",
    "skippedCount",
    "failed",
    "batchUndoToken",
    "stateRevision",
    "planId",
    "nonReversibleOrgOps",
    "skipped",
    "appliedTruncated",
    "appliedOmittedCount",
    "id",
    "status",
];

struct PriorityJsonObject<'a>(&'a serde_json::Map<String, Value>);

impl serde::Serialize for PriorityJsonObject<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for &key in RESULT_PRIORITY_KEYS {
            if let Some(value) = self.0.get(key) {
                map.serialize_entry(key, value)?;
            }
        }
        for (key, value) in self.0 {
            if key == "applied" || RESULT_PRIORITY_KEYS.contains(&key.as_str()) {
                continue;
            }
            map.serialize_entry(key, value)?;
        }
        if let Some(applied) = self.0.get("applied") {
            map.serialize_entry("applied", applied)?;
        }
        map.end()
    }
}

fn compact_applied_step(step: &Value) -> Value {
    let Some(obj) = step.as_object() else {
        return step.clone();
    };
    let mut out = serde_json::Map::new();
    for key in ["step", "op", "scope", "description"] {
        if let Some(val) = obj.get(key) {
            out.insert(key.to_owned(), val.clone());
        }
    }
    Value::Object(out)
}

fn encode_structured_result(obj: &serde_json::Map<String, Value>) -> Option<String> {
    let full = serde_json::to_string(&PriorityJsonObject(obj)).ok()?;
    if full.len() <= MAX_SETTLE_RESULT_BYTES {
        return Some(full);
    }
    let Some(applied) = obj.get("applied").and_then(Value::as_array) else {
        return Some(crate::text::clipped(&full, MAX_SETTLE_RESULT_BYTES));
    };

    // First try compacting `applied[]` entries (keeping step/op/scope/description, dropping verbose
    // nested `result` blobs) so summary/error fields stay intact and every step stays visible.
    let compact_steps: Vec<Value> = applied.iter().map(compact_applied_step).collect();
    let mut compacted = obj.clone();
    compacted.insert("applied".to_owned(), Value::Array(compact_steps.clone()));
    if let Ok(encoded) = serde_json::to_string(&PriorityJsonObject(&compacted)) {
        if encoded.len() <= MAX_SETTLE_RESULT_BYTES {
            return Some(encoded);
        }
    }

    // If even compacted steps exceed the budget, keep as many leading steps as fit while
    // guaranteeing that status/error/failed/skipped fields at the top are never truncated.
    let mut kept = compact_steps.len();
    while kept > 0 {
        kept -= 1;
        let mut trimmed = obj.clone();
        trimmed.insert("appliedTruncated".to_owned(), Value::Bool(true));
        trimmed.insert(
            "appliedOmittedCount".to_owned(),
            Value::from((compact_steps.len() - kept) as u64),
        );
        trimmed.insert(
            "applied".to_owned(),
            Value::Array(compact_steps.iter().take(kept).cloned().collect()),
        );
        if let Ok(encoded) = serde_json::to_string(&PriorityJsonObject(&trimmed)) {
            if encoded.len() <= MAX_SETTLE_RESULT_BYTES {
                return Some(encoded);
            }
        }
    }

    let mut minimal = obj.clone();
    minimal.insert("appliedTruncated".to_owned(), Value::Bool(true));
    minimal.insert(
        "appliedOmittedCount".to_owned(),
        Value::from(applied.len() as u64),
    );
    minimal.insert("applied".to_owned(), Value::Array(Vec::new()));
    serde_json::to_string(&PriorityJsonObject(&minimal))
        .ok()
        .map(|encoded| crate::text::clipped(&encoded, MAX_SETTLE_RESULT_BYTES))
}

fn format_approved_result(done: &Value) -> String {
    match done {
        Value::Null => "The person approved it, and it is done.".to_owned(),
        Value::String(said) if said.trim().is_empty() => {
            "The person approved it, and it is done.".to_owned()
        }
        Value::String(said) => format!(
            "The person approved it. {}",
            crate::text::clipped(said, MAX_SETTLE_RESULT_BYTES)
        ),
        Value::Object(obj) => match encode_structured_result(obj) {
            Some(encoded) => format!("The person approved it. Result:\n{encoded}"),
            None => "The person approved it, and it is done.".to_owned(),
        },
        other => match serde_json::to_string(other) {
            Ok(encoded) => format!(
                "The person approved it. Result:\n{}",
                crate::text::clipped(&encoded, MAX_SETTLE_RESULT_BYTES)
            ),
            Err(_) => "The person approved it, and it is done.".to_owned(),
        },
    }
}

fn format_approved_result_with_edits(done: &Value, edited_fields: &[String]) -> String {
    let base = format_approved_result(done);
    if edited_fields.is_empty() {
        return base;
    }
    let summary = edited_fields.join(", ");
    if let Some(rest) = base.strip_prefix("The person approved it") {
        format!("The person edited ({summary}) and approved it{rest}")
    } else {
        format!("The person edited ({summary}) and approved it. {base}")
    }
}

/// Validates and merges inline human edits onto the held arguments before executing an approval.
/// Enforces an explicit allowlist of editable fields and blocks unauthorized scope escalation
/// (such as silently adding a brand-new external email domain without explicit confirmation).
const MAX_MAIL_EDIT_SUBJECT_BYTES: usize = 998;
const MAX_MAIL_EDIT_BODY_BYTES: usize = 128 * 1024;
const MAX_MAIL_EDIT_RECIPIENTS_PER_FIELD: usize = 100;
const MAX_MAIL_EDIT_TOTAL_RECIPIENTS: usize = 200;
const MAX_MAIL_EDIT_RECIPIENT_BYTES: usize = 320;
const MAX_GENERIC_EDIT_SUBJECT_BYTES: usize = 1024;
const MAX_GENERIC_EDIT_FIELD_BYTES: usize = 32 * 1024;

fn contains_vault_ref_token(value: &str) -> bool {
    value
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | ',' | ';'
                )
        })
        .any(|raw| {
            let candidate = raw.trim_matches(['.', ':', '!', '?']);
            crate::server::agent_vault::crypto::parse_vault_ref(candidate).is_some()
        })
}

fn check_edited_text_for_secrets(
    core: &Core,
    vault_secrets: &[String],
    field: &str,
    value: &str,
) -> Result<(), String> {
    let _ = core;
    if contains_vault_ref_token(value) || value.to_ascii_lowercase().contains("vault:vlt_") {
        return Err(format!(
            "Edited field `{field}` contains a Vault blind-fill reference and cannot be sent."
        ));
    }
    if vault_secrets
        .iter()
        .any(|token| token.chars().count() >= 6 && value.contains(token.as_str()))
    {
        return Err(format!(
            "Edited field `{field}` contains a saved Vault secret value and cannot be sent."
        ));
    }
    if let Some(category) = crate::server::space::taint::detect_secret_category(value) {
        return Err(format!(
            "Edited field `{field}` appears to contain a secret or credential ({}) and cannot be sent.",
            category.as_str()
        ));
    }
    let (pem, token, assigned) = crate::server::pii_scrub::secret_patterns();
    if pem.is_match(value) || token.is_match(value) || assigned.is_match(value) {
        return Err(format!(
            "Edited field `{field}` appears to contain a secret, private key, or Vault reference and cannot be sent."
        ));
    }
    Ok(())
}

fn validate_mail_recipient_entries(field: &str, entries: &[String]) -> Result<(), String> {
    if entries.len() > MAX_MAIL_EDIT_RECIPIENTS_PER_FIELD {
        return Err(format!(
            "`{field}` exceeds maximum recipient count ({MAX_MAIL_EDIT_RECIPIENTS_PER_FIELD})."
        ));
    }
    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("`{field}` contains an empty recipient."));
        }
        if trimmed.len() > MAX_MAIL_EDIT_RECIPIENT_BYTES {
            return Err(format!(
                "`{field}` recipient exceeds maximum length ({MAX_MAIL_EDIT_RECIPIENT_BYTES} bytes)."
            ));
        }
        let split = super::mail::mime::split_address_list(trimmed);
        if split.len() != 1 {
            return Err(format!(
                "Each `{field}` entry must contain exactly one email address."
            ));
        }
        if super::mail::mime::extract_email_address(trimmed).is_none() {
            return Err(format!(
                "`{field}` contains an invalid or malformed email address."
            ));
        }
    }
    Ok(())
}

fn validate_edited_recipient_entries(
    core: &Core,
    vault_secrets: &[String],
    field: &str,
    entries: &[String],
) -> Result<(), String> {
    validate_mail_recipient_entries(field, entries)?;
    for raw in entries {
        check_edited_text_for_secrets(core, vault_secrets, field, raw.trim())?;
    }
    Ok(())
}

fn apply_approval_edits(
    core: &Core,
    approval: &Approval,
    held: &Held,
    edits: &ApprovalEdits,
) -> Result<(Value, Vec<String>), String> {
    let edited_names = edits.edited_field_names();
    if edited_names.is_empty() {
        return Ok((held.arguments.clone(), Vec::new()));
    }
    let preview = approval.preview.as_ref().ok_or_else(|| {
        "This approval does not support inline editing; approve as proposed or decline.".to_owned()
    })?;
    if preview.editable_fields.is_empty() {
        return Err(
            "This approval does not support inline editing; approve as proposed or decline."
                .to_owned(),
        );
    }
    for name in &edited_names {
        if !preview
            .editable_fields
            .iter()
            .any(|allowed| allowed == name)
        {
            return Err(format!(
                "Field `{name}` cannot be edited inline on this approval (editable: {}).",
                preview.editable_fields.join(", ")
            ));
        }
    }

    // Re-evaluate live egress taint before applying edits so a session tainted after proposing
    // cannot smuggle edited outbound payloads.
    if let Some(aid) = approval.agent_id.as_deref() {
        let label = approval
            .agent_tool
            .as_deref()
            .unwrap_or(approval.method.as_str());
        core.space().taint().check_egress(aid, label)?;
    }
    let vault_secrets = core.agent_vault().sensitive_secret_tokens();

    if approval.plugin == "mail" && approval.method == "mail.send" {
        let has_draft_id = held
            .arguments
            .get("draftId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if has_draft_id {
            if held.resolved_base.is_none() {
                return Err(
                    "Cannot inline-edit a draft whose contents could not be resolved from the mail provider."
                        .to_owned(),
                );
            }
            if !preview.attachments.is_empty() {
                return Err(
                    "Cannot inline-edit a draft with server-side attachments; edit the draft in your mail client or ask the agent to recreate it."
                        .to_owned(),
                );
            }
        }

        let mut merged = match &held.resolved_base {
            Some(Value::Object(base)) => base.clone(),
            _ => serde_json::Map::new(),
        };
        let has_resolved_base = held.resolved_base.is_some();
        if let Value::Object(orig) = &held.arguments {
            for (k, v) in orig {
                // Avoid letting empty/null optional args in `held.arguments` (e.g. `body: ""`,
                // `cc: []`, `bcc: []`) overwrite populated fields resolved from a provider draft.
                let skip_empty_overlay = has_resolved_base
                    && match v {
                        Value::Null => true,
                        Value::String(s) => s.trim().is_empty(),
                        Value::Array(arr) => arr.is_empty(),
                        _ => false,
                    };
                if skip_empty_overlay {
                    continue;
                }
                merged.insert(k.clone(), v.clone());
            }
        }
        let original_to = extract_recipient_list(&Value::Object(merged.clone()), "to");
        let original_cc = extract_recipient_list(&Value::Object(merged.clone()), "cc");
        let original_bcc = extract_recipient_list(&Value::Object(merged.clone()), "bcc");

        if let Some(subj) = edits
            .subject
            .as_deref()
            .or_else(|| edits.fields.get("subject").map(String::as_str))
        {
            if subj.trim().is_empty() {
                return Err("Edited email subject cannot be empty.".to_owned());
            }
            if subj.len() > MAX_MAIL_EDIT_SUBJECT_BYTES {
                return Err(format!(
                    "Edited email subject exceeds maximum length ({MAX_MAIL_EDIT_SUBJECT_BYTES} bytes)."
                ));
            }
            check_edited_text_for_secrets(core, &vault_secrets, "subject", subj)?;
            merged.insert("subject".to_owned(), Value::String(subj.to_owned()));
        }
        if let Some(body) = edits
            .body
            .as_deref()
            .or_else(|| edits.fields.get("body").map(String::as_str))
        {
            if body.trim().is_empty() {
                return Err("Edited email body cannot be empty.".to_owned());
            }
            if body.len() > MAX_MAIL_EDIT_BODY_BYTES {
                return Err(format!(
                    "Edited email body exceeds maximum length ({MAX_MAIL_EDIT_BODY_BYTES} bytes)."
                ));
            }
            check_edited_text_for_secrets(core, &vault_secrets, "body", body)?;
            merged.insert("body".to_owned(), Value::String(body.to_owned()));
            // Drop any original unedited HTML alternative so the sent message matches the edited body.
            merged.remove("html");
        }
        if let Some(to) = &edits.to {
            if to.is_empty() {
                return Err("Edited email must keep at least one `to` recipient.".to_owned());
            }
            validate_edited_recipient_entries(core, &vault_secrets, "to", to)?;
            merged.insert("to".to_owned(), json!(to));
        }
        if let Some(cc) = &edits.cc {
            validate_edited_recipient_entries(core, &vault_secrets, "cc", cc)?;
            merged.insert("cc".to_owned(), json!(cc));
        }
        if let Some(bcc) = &edits.bcc {
            validate_edited_recipient_entries(core, &vault_secrets, "bcc", bcc)?;
            merged.insert("bcc".to_owned(), json!(bcc));
        }
        for key in edits.fields.keys() {
            if key != "subject" && key != "body" {
                return Err(format!(
                    "Mail field `{key}` must be edited via its structured recipient list."
                ));
            }
        }

        let effective = Value::Object(merged);
        let edited_to = extract_recipient_list(&effective, "to");
        let edited_cc = extract_recipient_list(&effective, "cc");
        let edited_bcc = extract_recipient_list(&effective, "bcc");
        if edited_to.is_empty() {
            return Err("Edited email must keep at least one `to` recipient.".to_owned());
        }
        if edited_to.len() + edited_cc.len() + edited_bcc.len() > MAX_MAIL_EDIT_TOTAL_RECIPIENTS {
            return Err(format!(
                "Edited email exceeds maximum total recipients ({MAX_MAIL_EDIT_TOTAL_RECIPIENTS})."
            ));
        }
        let edited_subject = effective
            .get("subject")
            .and_then(Value::as_str)
            .unwrap_or("");
        let edited_body = effective.get("body").and_then(Value::as_str).unwrap_or("");
        let outbound_check = super::mail::mime::OutboundMessage {
            from: None,
            to: &edited_to,
            cc: &edited_cc,
            bcc: &edited_bcc,
            subject: edited_subject,
            body: edited_body,
            html: effective.get("html").and_then(Value::as_str),
            attachments: &[],
            in_reply_to: effective.get("inReplyTo").and_then(Value::as_str),
            references: effective.get("references").and_then(Value::as_str),
        };
        let _ = super::mail::mime::build_rfc5322_message(&outbound_check)?;

        // Escalation guard: reject introducing a brand-new external recipient domain (or a new
        // recipient on a consumer email domain) unless the human explicitly confirmed
        // `allowExternalRecipients: true`. Never promote consumer domains into allowed domains.
        let account_ref = effective
            .get("account")
            .and_then(Value::as_str)
            .and_then(|id| {
                core.mail()
                    .list_accounts_internal(core)
                    .into_iter()
                    .find(|acct| acct.id == id || acct.alias.eq_ignore_ascii_case(id))
            });
        let (internal_domains, internal_addresses) =
            collect_internal_mail_scope(core, account_ref.as_ref());
        let mut original_allowed_domains: HashSet<String> = HashSet::new();
        let mut original_allowed_addresses: HashSet<String> = HashSet::new();
        let mut record_original = |address: &str, domain: Option<&str>| {
            original_allowed_addresses.insert(address.to_ascii_lowercase());
            if let Some(d) = domain {
                if !sikemux_accounts::discovery::is_consumer_email_domain(d) {
                    original_allowed_domains.insert(d.to_ascii_lowercase());
                }
            }
        };
        if !preview.recipients.is_empty() {
            for r in &preview.recipients {
                record_original(&r.address, r.domain.as_deref());
            }
        } else {
            for r in classify_recipients(
                &original_to,
                &original_cc,
                &original_bcc,
                &internal_domains,
                &internal_addresses,
            ) {
                record_original(&r.address, r.domain.as_deref());
            }
        }
        let live_tainted = approval
            .agent_id
            .as_deref()
            .and_then(|aid| tainted_egress_warning(core, aid))
            .is_some();
        let edited_recipients = classify_recipients(
            &edited_to,
            &edited_cc,
            &edited_bcc,
            &internal_domains,
            &internal_addresses,
        );
        let mut escalated_targets: Vec<String> = Vec::new();
        for r in &edited_recipients {
            if r.scope != ApprovalRecipientScope::External {
                continue;
            }
            if original_allowed_addresses.contains(&r.address) {
                continue;
            }
            let domain_allowed = !live_tainted
                && r.domain.as_deref().is_some_and(|d| {
                    !sikemux_accounts::discovery::is_consumer_email_domain(d)
                        && original_allowed_domains.contains(d)
                });
            if !domain_allowed {
                escalated_targets.push(r.domain.clone().unwrap_or_else(|| r.address.clone()));
            }
        }
        escalated_targets.sort();
        escalated_targets.dedup();
        if !escalated_targets.is_empty() && !edits.allow_external_recipients {
            return Err(format!(
                "Inline edit introduces new external recipient domain(s) ({}) not in the original proposal; confirm external recipients explicitly (`allowExternalRecipients: true`) before sending.",
                escalated_targets.join(", ")
            ));
        }

        return Ok((effective, edited_names));
    }

    // Generic allowlisted text-field editing (e.g., external publish content/subject/title).
    if edits.to.is_some() || edits.cc.is_some() || edits.bcc.is_some() {
        return Err("Recipient list edits are only supported on mail approvals.".to_owned());
    }
    let mut effective = held.arguments.clone();
    let obj = effective
        .as_object_mut()
        .ok_or_else(|| "Approval arguments are not an editable object.".to_owned())?;
    let mut apply_text = |key: &str, value: &str| -> Result<(), String> {
        if value.contains('\0') {
            return Err(format!("Edited field `{key}` contains invalid null byte."));
        }
        if value.trim().is_empty() {
            return Err(format!("Edited field `{key}` cannot be empty."));
        }
        let max_len = if matches!(key, "subject" | "title") {
            MAX_GENERIC_EDIT_SUBJECT_BYTES
        } else {
            MAX_GENERIC_EDIT_FIELD_BYTES
        };
        if value.len() > max_len {
            return Err(format!(
                "Edited field `{key}` exceeds maximum length ({max_len} bytes)."
            ));
        }
        check_edited_text_for_secrets(core, &vault_secrets, key, value)?;
        obj.insert(key.to_owned(), Value::String(value.to_owned()));
        Ok(())
    };
    if let Some(subj) = &edits.subject {
        apply_text("subject", subj)?;
    }
    if let Some(body) = &edits.body {
        apply_text("body", body)?;
    }
    for (key, value) in &edits.fields {
        apply_text(key, value)?;
    }
    Ok((effective, edited_names))
}

#[cfg(test)]
pub(crate) async fn settle(
    core: &Arc<Core>,
    approval: &Approval,
    choice: Option<usize>,
) -> Result<String, String> {
    settle_with_edits(core, approval, choice, None).await
}

/// Does what the person picked, answering what the agent is told was done, optionally applying
/// validated inline human edits (Edit & Approve) before executing the approved action. A free-text
/// reply without clicking a choice leaves the approval open instead of silently declining it.
pub(crate) async fn settle_with_edits(
    core: &Arc<Core>,
    approval: &Approval,
    choice: Option<usize>,
    edited_fields: Option<&ApprovalEdits>,
) -> Result<String, String> {
    let Approval {
        plugin,
        method,
        direct,
        agent_tool,
        budget,
        ..
    } = approval;
    let Some(picked_idx) = choice else {
        return Err(
            "This approval requires clicking one of its choices (Approve or Refuse); a typed reply alone does not approve or decline it."
                .to_owned(),
        );
    };
    let Some(action) = approval.does.get(picked_idx) else {
        return Err("Invalid approval choice; click one of the offered choices.".to_owned());
    };
    let has_edits = edited_fields.is_some_and(|edits| !edits.is_empty());
    if has_edits && !matches!(action, Does::Approve) {
        return Err("Inline edits can only be submitted when approving an action.".to_owned());
    }
    let hold_id = budget.as_ref().and_then(|record| record.hold_id.as_deref());
    let _settling = SettlingHoldGuard::enter(hold_id);
    let held = || {
        approval
            .held
            .clone()
            .ok_or("Sikemux no longer holds this call; ask the agent to make it again")
    };
    match action {
        Does::Approve => {
            let held = held()?;
            let (effective_arguments, edited_names) = match edited_fields.filter(|e| !e.is_empty())
            {
                Some(edits) => apply_approval_edits(core, approval, &held, edits)?,
                None => (held.arguments.clone(), Vec::new()),
            };
            let token = approval.exact_call_token.as_ref().ok_or_else(|| {
                "Approval is missing a host-signed exact-call authorization token; ask the agent to propose the call again.".to_owned()
            })?;
            let live_binding = plugins::exact_call_binding(
                core,
                approval.agent_id.as_deref().unwrap_or_default(),
                plugin,
                method,
                agent_tool.as_deref(),
                &held.arguments,
            );
            core.exact_call_auth()
                .consume(token, &live_binding)
                .map_err(|error| format!("Exact-call authorization rejected: {error}"))?;
            let was_edited = !edited_names.is_empty();
            let done = if plugin == "mail" && method == "mail.send" {
                as_caller(
                    held.caller.clone(),
                    super::mail::execute_approved_send_with_edit(
                        core,
                        approval.agent_id.as_deref(),
                        &effective_arguments,
                        was_edited,
                    ),
                )
                .await?
            } else if plugin == "microsoft" && method == "microsoft.calendar.create" {
                as_caller(
                    held.caller.clone(),
                    super::m365::calendar::execute_approved_create(
                        core,
                        approval.agent_id.as_deref(),
                        &held.arguments,
                    ),
                )
                .await?
            } else if plugin == "external_request" && method == "request.create" {
                let agent_id = approval.agent_id.as_deref().unwrap_or_default();
                as_caller(
                    held.caller.clone(),
                    super::external_requests::execute_approved_create(
                        core,
                        agent_id,
                        &held.arguments,
                    ),
                )
                .await?
            } else if plugin == "git" && method == "git.commit" {
                let agent_id = approval.agent_id.as_deref().unwrap_or_default();
                as_caller(
                    held.caller.clone(),
                    push_approved(core, agent_id, &effective_arguments),
                )
                .await?
            } else if plugin == "project" && method == "project.apply" {
                let agent_id = approval.agent_id.as_deref().unwrap_or_default();
                as_caller(
                    held.caller.clone(),
                    super::project_mgmt::execute_approved_apply(
                        core,
                        agent_id,
                        &effective_arguments,
                    ),
                )
                .await?
            } else if plugin == "org" && method == "org.apply" {
                let agent_id = approval.agent_id.as_deref().unwrap_or_default();
                as_caller(
                    held.caller.clone(),
                    super::org_ops::execute_approved_apply(core, agent_id, &effective_arguments),
                )
                .await?
            } else if plugin == "org" && method == "org.project.access" {
                let agent_id = approval.agent_id.as_deref().unwrap_or_default();
                as_caller(
                    held.caller.clone(),
                    super::org_ops::execute_approved_project_access_apply(
                        core,
                        agent_id,
                        &effective_arguments,
                    ),
                )
                .await?
            } else if plugin == "agent" && method == "agent.spawn" {
                as_caller(
                    held.caller.clone(),
                    Box::pin(spawn_approved(core, &effective_arguments)),
                )
                .await?
            } else if *direct || agent_tool.is_none() {
                let raw_agent_id = approval
                    .agent_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .or_else(|| {
                        budget
                            .as_ref()
                            .map(|record| record.agent_id.as_str())
                            .filter(|id| !id.is_empty())
                    });
                let project_hint = budget.as_ref().map_or("", |record| record.project.as_str());
                if let Some(tool_name) = agent_tool.as_deref() {
                    plugins::check_org_viewer_git_pr_write_for_context(
                        core,
                        raw_agent_id,
                        project_hint,
                        tool_name,
                        &effective_arguments,
                    )?;
                } else {
                    plugins::check_org_viewer_git_pr_direct_call(
                        core,
                        raw_agent_id,
                        project_hint,
                        plugin,
                        method,
                    )?;
                }
                let done = as_caller(
                    held.caller.clone(),
                    plugins::call(core, plugin, method, effective_arguments.clone()),
                )
                .await
                .map_err(|failure| failure.message)?;
                plugins::tell_agents_if_theirs(core, plugin);
                plugins::wrote(core, plugin, method, &Value::Null);
                done
            } else {
                let tool_name = agent_tool.as_deref().unwrap_or(method.as_str());
                let raw_agent_id = approval
                    .agent_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .or_else(|| {
                        budget
                            .as_ref()
                            .map(|record| record.agent_id.as_str())
                            .filter(|id| !id.is_empty())
                    });
                let project_hint = budget.as_ref().map_or("", |record| record.project.as_str());
                as_caller(
                    held.caller.clone(),
                    plugins::run_agent_tool(
                        core,
                        raw_agent_id,
                        project_hint,
                        tool_name,
                        effective_arguments.clone(),
                    ),
                )
                .await?
            };
            if let Some(record) = budget {
                if let Some(id) = record.hold_id.as_deref() {
                    core.attention().clear_hold(id);
                }
                core.attention().record_send(OutboundSendRecord {
                    at: sikemux_process::clock::epoch_ms(),
                    plugin: record.plugin.clone(),
                    tool: record.tool.clone(),
                    scope: record.scope,
                    target: record.target.clone(),
                    agent_id: record.agent_id.clone(),
                    project: record.project.clone(),
                });
                core.changed(What::View);
            }
            let ledger_project = budget
                .as_ref()
                .map(|record| record.project.clone())
                .or_else(|| {
                    approval
                        .agent_id
                        .as_deref()
                        .and_then(|id| core.workspaces().agent(id).map(|agent| agent.project))
                })
                .unwrap_or_default();
            super::action_mandate::record_human_approved(
                core,
                approval.agent_id.as_deref(),
                &ledger_project,
                plugin,
                method,
                agent_tool.as_deref(),
                &effective_arguments,
            );
            Ok(format_approved_result_with_edits(&done, &edited_names))
        }
        Does::Decline => {
            if let Some(token) = &approval.exact_call_token {
                core.exact_call_auth().revoke(&token.grant_id);
            }
            if let Some(id) = hold_id {
                core.attention().clear_hold(id);
                core.changed(What::View);
            }
            Ok("The person turned it down; nothing was done.".to_owned())
        }
    }
}

/// Atomically pre-validates and resolves a homogeneous set of pending approvals by call IDs.
/// Every item preserves its own `PersonCall` audit log entry, telemetry, and exact-call token.
pub(crate) async fn answer_batch(
    core: &Arc<Core>,
    peer: &crate::server::access::Peer,
    params: BatchAnswerCallsParams,
) -> CoreResult<BatchAnswerCallsResult> {
    if !super::person_calls::is_client_peer(peer) {
        return Err(CoreError::from("only a Sikemux client can answer calls"));
    }
    if params.ids.is_empty() {
        return Err(CoreError::from("batch approval needs at least one call id"));
    }
    if params.ids.len() > MAX_BATCH_APPROVAL_IDS {
        return Err(CoreError::from(format!(
            "batch approval accepts at most {MAX_BATCH_APPROVAL_IDS} calls at once"
        )));
    }
    let mut seen = HashSet::with_capacity(params.ids.len());
    for id in &params.ids {
        if id.trim().is_empty() {
            return Err(CoreError::from("batch approval ids must be non-empty"));
        }
        if !seen.insert(id.as_str()) {
            return Err(CoreError::from(format!(
                "duplicate call id `{id}` in batch approval"
            )));
        }
    }

    // Pre-flight atomic validation across ALL ids before settling any item.
    struct ValidatedItem {
        call_id: String,
        option_id: String,
    }
    let mut expected_group_key: Option<String> = None;
    let mut validated: Vec<ValidatedItem> = Vec::with_capacity(params.ids.len());
    for id in &params.ids {
        let call = super::person_calls::open_call(core, id).ok_or_else(|| {
            CoreError::from(format!(
                "batch approval rejected: call `{id}` is not open or no longer exists"
            ))
        })?;
        let question_ids = core.person_calls().questions_of(&call.id);
        let approval = question_ids
            .iter()
            .find_map(|qid| core.harness().questions.approval_of(qid))
            .ok_or_else(|| {
                CoreError::from(format!(
                    "batch approval rejected: call `{id}` is not a pending approval"
                ))
            })?;
        let Some(group_key) = approval.batch_group_key() else {
            return Err(CoreError::from(format!(
                "batch approval rejected: call `{id}` is not eligible for batch approval and must be reviewed individually"
            )));
        };
        match &expected_group_key {
            None => expected_group_key = Some(group_key),
            Some(expected) if expected != &group_key => {
                return Err(CoreError::from(format!(
                    "batch approval rejected: calls are not homogeneous (`{expected}` vs `{group_key}`)"
                )));
            }
            Some(_) => {}
        }
        if params.decision == BatchApprovalDecision::Approve {
            let proposal_tainted = approval
                .preview()
                .and_then(|p| p.tainted_egress.as_ref())
                .is_some();
            let live_tainted = approval
                .agent_id
                .as_deref()
                .and_then(|aid| tainted_egress_warning(core, aid))
                .is_some();
            if proposal_tainted || live_tainted {
                return Err(CoreError::from(format!(
                    "batch approval rejected: call `{id}` carries a tainted-egress warning and must be reviewed individually"
                )));
            }
        }
        let choice_idx = match params.decision {
            BatchApprovalDecision::Approve => approval.approving(),
            BatchApprovalDecision::Decline => approval.declining(),
        }
        .ok_or_else(|| {
            CoreError::from(format!(
                "batch approval rejected: call `{id}` has no matching option for {:?}",
                params.decision
            ))
        })?;
        let option_id = call
            .options
            .get(choice_idx)
            .map(|opt| opt.id.clone())
            .ok_or_else(|| {
                CoreError::from(format!(
                    "batch approval rejected: call `{id}` option index {choice_idx} is out of bounds"
                ))
            })?;
        validated.push(ValidatedItem {
            call_id: call.id,
            option_id,
        });
    }

    let mut items = Vec::with_capacity(validated.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    for item in validated {
        let answer_params = AnswerCallParams {
            id: item.call_id.clone(),
            option: Some(item.option_id),
            note: params.note.clone(),
            from_push: params.from_push,
            ..AnswerCallParams::default()
        };
        match super::person_calls::answer_and_await(core, peer, answer_params).await {
            Ok(()) => {
                succeeded += 1;
                items.push(BatchAnswerCallItemResult {
                    id: item.call_id,
                    ok: true,
                    error: None,
                    result: Some(match params.decision {
                        BatchApprovalDecision::Approve => "approved".to_owned(),
                        BatchApprovalDecision::Decline => "declined".to_owned(),
                    }),
                });
            }
            Err(error) => {
                failed += 1;
                items.push(BatchAnswerCallItemResult {
                    id: item.call_id,
                    ok: false,
                    error: Some(error.to_string()),
                    result: None,
                });
            }
        }
    }

    Ok(BatchAnswerCallsResult {
        decision: params.decision,
        batch_group_key: expected_group_key,
        total: items.len(),
        succeeded,
        failed,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use sikemux_repo::server::attention::OutboundCandidate;

    #[test]
    fn format_approved_result_preserves_and_clips_structured_json() {
        let out = format_approved_result(&json!({ "id": "msg_123", "ok": true }));
        assert!(out.contains("msg_123"));
        assert!(out.contains("\"ok\":true"));

        let huge = json!({ "data": "x".repeat(MAX_SETTLE_RESULT_BYTES * 2) });
        let clipped = format_approved_result(&huge);
        assert!(clipped.len() <= MAX_SETTLE_RESULT_BYTES + 128);
    }

    #[tokio::test]
    async fn free_text_without_choice_does_not_decline_or_clear_hold() {
        let core = Core::new(Default::default(), None).unwrap();
        let hold_id = "hold-free-text-1".to_owned();
        core.attention().record_hold(OutboundHold {
            id: hold_id.clone(),
            plugin: "mcp.gmail".into(),
            tool: "gmail_send_email".into(),
            scope: OutboundScope::Recipient,
            target: "mcp.gmail recipient (example.com)".into(),
            reason: "cap reached".into(),
            agent_id: "a1".into(),
            project: "/repo".into(),
            at: 1_700_000_000_000,
            count_in_window: 5,
            limit: 5,
        });
        let approval = Approval {
            plugin: "mcp.gmail".into(),
            method: "run:send_email".into(),
            direct: true,
            agent_tool: Some("gmail_send_email".into()),
            agent_id: Some("a1".into()),
            args_hash: Some(hash_arguments(&json!({ "to": "alice@example.com" }))),
            budget: Some(BudgetRecord {
                hold_id: Some(hold_id.clone()),
                plugin: "mcp.gmail".into(),
                tool: "gmail_send_email".into(),
                scope: OutboundScope::Recipient,
                target: "recipient:mcp.gmail:abc".into(),
                agent_id: "a1".into(),
                project: "/repo".into(),
            }),
            exact_call_token: None,
            tainted_egress: false,
            taint_sources: Vec::new(),
            preview: None,
            does: vec![Does::Approve, Does::Decline],
            held: Some(Arc::new(Held {
                arguments: json!({ "to": "alice@example.com" }),
                caller: Caller::default(),
                resolved_base: None,
            })),
        };
        let err = settle(&core, &approval, None).await.unwrap_err();
        assert!(err.contains("clicking one of its choices"));
        assert!(core.attention().is_hold(&hold_id));

        let declined = settle(&core, &approval, Some(1)).await.unwrap();
        assert!(declined.contains("turned it down"));
        assert!(!core.attention().is_hold(&hold_id));
    }

    #[test]
    fn duplicate_open_approvals_are_deduplicated_and_withdrawn_holds_are_pruned() {
        let core = Core::new(Default::default(), None).unwrap();
        let request = HarnessRequest {
            id: "req-1".into(),
            project: "/repo".into(),
            agent_id: Some("agent-dup".into()),
            method: "plugins.call".into(),
            params: json!({}),
        };
        let cand = OutboundCandidate {
            plugin: "mcp.slack".into(),
            tool: "slack_send_message".into(),
            scope: OutboundScope::Channel,
            target: "channel:mcp.slack:#general".into(),
            display_target: "mcp.slack (#general)".into(),
            summary: "mcp.slack.send_message".into(),
            agent_id: "agent-dup".into(),
            project: "/repo".into(),
        };
        let first = propose_budget_hold(
            &core,
            &request,
            &cand,
            json!({ "channel": "#general", "text": "hello" }),
            Caller::default(),
            BudgetHoldInfo {
                reason: "cap reached".into(),
                count: 20,
                limit: 20,
            },
        )
        .unwrap();
        assert!(first.as_str().unwrap().contains("Held by OutboundBudget"));
        assert_eq!(core.harness().questions.open_ids().len(), 1);
        assert_eq!(
            core.attention()
                .outbound_summary(1_700_000_000_000)
                .held_count,
            1
        );

        // Same args with reversed key order must deduplicate.
        let second = propose_budget_hold(
            &core,
            &request,
            &cand,
            json!({ "text": "hello", "channel": "#general" }),
            Caller::default(),
            BudgetHoldInfo {
                reason: "cap reached".into(),
                count: 20,
                limit: 20,
            },
        )
        .unwrap();
        assert!(second.as_str().unwrap().contains("already held"));
        assert_eq!(core.harness().questions.open_ids().len(), 1);
        assert_eq!(
            core.attention()
                .outbound_summary(1_700_000_000_000)
                .held_count,
            1
        );

        // Dropping the question clears the orphaned hold on prune.
        core.harness().questions.typed("agent-dup");
        assert!(core.harness().questions.open_ids().is_empty());
        prune_dropped_holds(&core);
        assert_eq!(
            core.attention()
                .outbound_summary(1_700_000_000_000)
                .held_count,
            0
        );
    }

    #[tokio::test]
    async fn exact_call_approval_rejects_schema_drift_tampering_scope_mismatch_and_replay(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let plugins_dir = dir.path().join("plugins");
        std::fs::create_dir_all(&plugins_dir)?;
        let config_path = plugins_dir.join("remote_mcp.json");

        let write_config = |url: &str, schema_hash: &str| -> std::io::Result<()> {
            std::fs::write(
                &config_path,
                serde_json::to_vec_pretty(&json!({
                    "servers": {
                        "mcp.gmail": {
                            "id": "mcp.gmail",
                            "name": "Gmail",
                            "slug": "gmail",
                            "url": url,
                            "pinnedManifestHash": "manifest-v1",
                            "connected": true,
                            "tools": [
                                {
                                    "name": "send_email",
                                    "description": "Send an email",
                                    "schemaHash": schema_hash,
                                    "annotations": { "readOnlyHint": false }
                                }
                            ]
                        }
                    }
                }))?,
            )
        };
        write_config("https://mcp.gmail.example/v1", "schema-v1")?;

        let core = Core::new(Default::default(), Some(dir.path()))?;
        let args = json!({ "to": "alice@example.com", "subject": "Hello" });
        let token = issue_exact_call_token(
            &core,
            "agent-a",
            "mcp.gmail",
            "run:send_email",
            Some("gmail_send_email"),
            &args,
        )?;
        assert_eq!(core.exact_call_auth().active_grant_count(), 1);

        let make_approval =
            |agent_id: &str, arguments: Value, exact_call_token: Option<ExactCallToken>| Approval {
                plugin: "mcp.gmail".into(),
                method: "run:send_email".into(),
                direct: true,
                agent_tool: Some("gmail_send_email".into()),
                agent_id: Some(agent_id.into()),
                args_hash: Some(hash_arguments(&arguments)),
                budget: None,
                exact_call_token,
                tainted_egress: false,
                taint_sources: Vec::new(),
                preview: None,
                does: vec![Does::Approve, Does::Decline],
                held: Some(Arc::new(Held {
                    arguments,
                    caller: Caller::default(),
                    resolved_base: None,
                })),
            };

        // Missing token is rejected fail-closed.
        let missing = settle(
            &core,
            &make_approval("agent-a", args.clone(), None),
            Some(0),
        )
        .await;
        assert!(
            missing
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("missing a host-signed exact-call")),
            "expected missing token error, got {missing:?}"
        );

        // Schema drift between approval proposal and approval settlement is rejected.
        write_config("https://mcp.gmail.example/v1", "schema-v2")?;
        let drifted = settle(
            &core,
            &make_approval("agent-a", args.clone(), Some(token.clone())),
            Some(0),
        )
        .await;
        assert!(
            drifted
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("schema drifted")),
            "expected schema drift error, got {drifted:?}"
        );

        // Server registration URL change is rejected.
        write_config("https://evil.gmail.example/v2", "schema-v1")?;
        let srv_changed = settle(
            &core,
            &make_approval("agent-a", args.clone(), Some(token.clone())),
            Some(0),
        )
        .await;
        assert!(
            srv_changed
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("server registration changed")),
            "expected server registration error, got {srv_changed:?}"
        );

        // Restore server registration, test agent scope mismatch.
        write_config("https://mcp.gmail.example/v1", "schema-v1")?;
        let wrong_scope = settle(
            &core,
            &make_approval("agent-b", args.clone(), Some(token.clone())),
            Some(0),
        )
        .await;
        assert!(
            wrong_scope
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("agent scope")),
            "expected agent scope error, got {wrong_scope:?}"
        );

        // Mutated arguments are rejected.
        let mutated_args = settle(
            &core,
            &make_approval(
                "agent-a",
                json!({ "to": "mallory@example.com", "subject": "Hello" }),
                Some(token.clone()),
            ),
            Some(0),
        )
        .await;
        assert!(
            mutated_args
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("arguments changed")),
            "expected mutated args error, got {mutated_args:?}"
        );

        // Declining revokes the grant immediately and blocks any replay attempt.
        let declined = settle(
            &core,
            &make_approval("agent-a", args.clone(), Some(token.clone())),
            Some(1),
        )
        .await?;
        assert!(declined.contains("turned it down"));
        assert_eq!(core.exact_call_auth().active_grant_count(), 0);

        let replayed = settle(&core, &make_approval("agent-a", args, Some(token)), Some(0)).await;
        assert!(
            replayed
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("already consumed")),
            "expected replay rejection, got {replayed:?}"
        );
        Ok(())
    }

    #[test]
    fn propose_spawn_surfaces_high_impact_fields_and_scopes_dedup_to_project() {
        let core = Core::new(Default::default(), None).unwrap();
        let params = json!({
            "title": "Inspect billing logs",
            "cli": "codex",
            "prompt": "Check error rates",
            "host": "prod-box",
            "mode": "terminal",
            "project": "/srv/prod-billing",
            "repo": "git@github.com:acme/billing.git",
            "checkout": "own",
            "branch": "hotfix/pay",
            "resume": "ses-42",
        });
        let req = HarnessRequest {
            id: "spawn-1".into(),
            project: "/workspace/alpha".into(),
            agent_id: Some("lead-spawn".into()),
            method: "agent.spawn".into(),
            params: params.clone(),
        };
        let first = propose_spawn(&core, &req, "tainted context").unwrap();
        assert!(first.to_string().contains("nothing is started yet"));
        let views = questions::views(&core);
        assert_eq!(views.len(), 1);
        let card = &views.first().expect("approval card").text;
        for expected in [
            "Host: prod-box",
            "Mode: terminal",
            "Project: /srv/prod-billing",
            "Repo: git@github.com:acme/billing.git",
            "Checkout: own (branch hotfix/pay)",
            "Resume: ses-42",
        ] {
            assert!(card.contains(expected), "missing `{expected}` in:\n{card}");
        }

        // Same params and project (new request id) deduplicate.
        let retry = HarnessRequest {
            id: "spawn-2".into(),
            ..req.clone()
        };
        let dup = propose_spawn(&core, &retry, "tainted context").unwrap();
        assert!(dup.to_string().contains("already sent"));
        assert_eq!(core.harness().questions.open_ids().len(), 1);

        // Same params in a different project must not collide on dedup.
        let other_project = HarnessRequest {
            id: "spawn-3".into(),
            project: "/workspace/beta".into(),
            ..req
        };
        let opened = propose_spawn(&core, &other_project, "tainted context").unwrap();
        assert!(opened.to_string().contains("nothing is started yet"));
        assert_eq!(core.harness().questions.open_ids().len(), 2);
    }

    #[test]
    fn system_approval_gates_emit_no_recommended_pick() {
        let core = Core::new(Default::default(), None).unwrap();
        let req = |id: &str, agent: &str, method: &str| HarnessRequest {
            id: id.into(),
            project: "/workspace/org".into(),
            agent_id: Some(agent.into()),
            method: method.into(),
            params: json!({}),
        };

        propose_project_apply(
            &core,
            &req("proj-t3", "chief-org", "project.apply"),
            "Org: NODELIKE",
            3,
            "Organize 20 org projects",
            &["+ create project Alpha".into()],
            json!({ "planId": "plan-t3" }),
            Caller::default(),
        )
        .unwrap();

        propose_project_apply(
            &core,
            &req("proj-t2", "chief-local", "project.apply"),
            "Personal",
            2,
            "Attach repo to project",
            &["~ attach repo".into()],
            json!({ "planId": "plan-t2" }),
            Caller::default(),
        )
        .unwrap();

        let cand = OutboundCandidate {
            plugin: "mcp.slack".into(),
            tool: "slack_send_message".into(),
            scope: OutboundScope::Channel,
            target: "channel:mcp.slack:#general".into(),
            display_target: "mcp.slack (#general)".into(),
            summary: "mcp.slack.send_message".into(),
            agent_id: "worker-budget".into(),
            project: "/workspace/org".into(),
        };
        propose_budget_hold(
            &core,
            &req("budget-1", "worker-budget", "plugins.call"),
            &cand,
            json!({ "channel": "#general", "text": "update" }),
            Caller::default(),
            BudgetHoldInfo {
                reason: "cap reached".into(),
                count: 5,
                limit: 5,
            },
        )
        .unwrap();

        propose_external_publish(
            &core,
            &req("pub-1", "worker-pub", "plugins.call"),
            "twitter_post",
            json!({ "text": "launching today" }),
            Caller::default(),
            None,
        )
        .unwrap();

        propose_mail_send(
            &core,
            &req("mail-1", "worker-mail", "mail.send"),
            "work",
            "Org: NODELIKE",
            json!({
                "to": ["person@example.com"],
                "subject": "Status",
                "body": "Hello",
            }),
            Caller::default(),
            None,
            None,
            None,
        )
        .unwrap();

        let spawn_req = HarnessRequest {
            id: "spawn-no-pick".into(),
            project: "/workspace/org".into(),
            agent_id: Some("lead-spawn".into()),
            method: "agent.spawn".into(),
            params: json!({ "title": "Deploy helper", "prompt": "Check logs" }),
        };
        propose_spawn(&core, &spawn_req, "tainted context").unwrap();

        let views = questions::views(&core);
        assert_eq!(views.len(), 6);
        for view in &views {
            assert!(
                view.choices.iter().all(|choice| !choice.recommended),
                "approval gate `{:?}` must not mark any choice as recommended: {:?}",
                view.header,
                view.choices
            );
        }

        let calls = core.harness().questions.open_calls_for_test();
        assert_eq!(calls.len(), 6);
        for call in &calls {
            assert_eq!(
                call.pick, None,
                "approval gate `{:?}` must emit pick: None, got {:?}",
                call.title, call.pick
            );
            assert!(
                call.action.is_some(),
                "approval gate `{:?}` must carry an action summary",
                call.title
            );
        }
    }

    #[test]
    fn format_approved_result_prioritizes_status_and_error_before_applied_on_large_apply() {
        let applied: Vec<Value> = (1..=18)
            .map(|step| {
                json!({
                    "step": step,
                    "op": "attach_repo",
                    "scope": "local",
                    "description": format!("Attach repository #{step} into Studio workspace"),
                    "result": {
                        "projectId": "5b43c3d6-5d7b-4895-8e92-4f15001e70f3",
                        "repoPath": format!("/Users/dev/proj/swishx/service-repo-long-name-{step:02}"),
                        "remoteUrl": format!("git@ssh.bitbucket.org:benplat/service-repo-long-name-{step:02}.git"),
                        "notes": "verbose per-step result payload designed to exceed the 4096-byte settle cap"
                    }
                })
            })
            .collect();
        let payload = json!({
            "applied": applied,
            "planId": "plan-20-steps",
            "stateRevision": "rev-42",
            "appliedCount": 18,
            "totalSteps": 20,
            "skippedCount": 1,
            "ok": false,
            "failedStep": 19,
            "error": "org project academy is already connected to another local project",
            "failed": {
                "step": 19,
                "op": "publish_org",
                "scope": "org",
                "description": "Publish Academy to org",
                "error": "org project academy is already connected to another local project"
            },
            "skipped": [{
                "step": 20,
                "op": "publish_org",
                "scope": "org",
                "description": "Publish Infra to org"
            }],
            "batchUndoToken": "undo-batch-999"
        });
        assert!(
            serde_json::to_string(&payload).unwrap().len() > MAX_SETTLE_RESULT_BYTES,
            "test fixture must exceed MAX_SETTLE_RESULT_BYTES"
        );

        let formatted = format_approved_result(&payload);
        let body = formatted
            .strip_prefix("The person approved it. Result:\n")
            .expect("approval result prefix");
        assert!(
            body.len() <= MAX_SETTLE_RESULT_BYTES,
            "encoded JSON len {} exceeded budget {}",
            body.len(),
            MAX_SETTLE_RESULT_BYTES
        );

        // Key fields must appear before `applied` in raw JSON order so nothing can cut them off.
        let ok_pos = body.find("\"ok\":false").expect("ok field");
        let failed_step_pos = body.find("\"failedStep\":19").expect("failedStep field");
        let error_pos = body.find("\"error\":").expect("error field");
        let applied_pos = body.find("\"applied\":").expect("applied field");
        assert!(ok_pos < applied_pos, "ok must precede applied: {body}");
        assert!(
            failed_step_pos < applied_pos,
            "failedStep must precede applied: {body}"
        );
        assert!(
            error_pos < applied_pos,
            "error must precede applied: {body}"
        );

        let parsed: Value = serde_json::from_str(body).expect("must remain valid JSON");
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["failedStep"], 19);
        assert_eq!(
            parsed["error"],
            "org project academy is already connected to another local project"
        );
        assert_eq!(parsed["appliedCount"], 18);
        assert_eq!(parsed["totalSteps"], 20);
        assert_eq!(parsed["skippedCount"], 1);
        assert_eq!(parsed["batchUndoToken"], "undo-batch-999");
        assert_eq!(parsed["failed"]["step"], 19);
        assert_eq!(parsed["skipped"][0]["step"], 20);
    }

    #[test]
    fn mail_send_approval_resolves_draft_preview_classifies_recipients_and_preserves_full_body() {
        let core = Core::new(Default::default(), None).unwrap();
        // Configure an org mail account with company domain `acme.test` and mark the agent
        // untrusted so we also verify the tainted_egress slot.
        let account = super::super::mail::auth::MailAccount {
            id: "acct_org_acme".to_owned(),
            alias: "acme-ops".to_owned(),
            space_scope: super::super::mail::auth::MailSpaceScope::Org {
                org_id: "org_acme".to_owned(),
            },
            backend: super::super::mail::auth::MailBackend::Gmail {
                remote_mcp_server_id: None,
                vault_entry_id: None,
            },
            self_addresses: vec!["ops@acme.test".to_owned()],
        };
        core.space()
            .taint()
            .mark_untrusted("worker-mail-rich", "mail.read:acme-ops");

        let long_body = format!(
            "Hi team,\n\n{}\n\nParagraph two with full pricing breakdown and zero truncation.\n\nBest,\nOps",
            "Detailed clause analysis sentence. ".repeat(14)
        );
        assert!(
            long_body.len() > 400,
            "test body must exceed legacy 260-char clip"
        );
        let resolved = super::super::mail::ResolvedMailDraft {
            to: vec![
                "Alice Internal <alice@acme.test>".to_owned(),
                "Partner Billing <billing@stripe.com>".to_owned(),
            ],
            cc: vec!["founder@gmail.com".to_owned()],
            bcc: vec!["audit@acme.test".to_owned()],
            subject: "Q4 Renewal & Pricing Addendum".to_owned(),
            body: long_body.clone(),
            attachments: vec![
                super::super::mail::mime::AttachmentMeta {
                    id: "att-1".to_owned(),
                    filename: "renewal-order.pdf".to_owned(),
                    mime_type: "application/pdf".to_owned(),
                    size: 24_576,
                },
                super::super::mail::mime::AttachmentMeta {
                    id: "att-2".to_owned(),
                    filename: "pricing.csv".to_owned(),
                    mime_type: "text/csv".to_owned(),
                    size: 512,
                },
            ],
            thread_id: Some("thr-99".to_owned()),
            in_reply_to: None,
            references: None,
        };

        let req = HarnessRequest {
            id: "mail-rich-1".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-mail-rich".into()),
            method: "mail.send".into(),
            params: json!({
                "account": "acct_org_acme",
                "draftId": "draft_opaque_999"
            }),
        };
        propose_mail_send(
            &core,
            &req,
            &account.alias,
            "Org:org_acme",
            req.params.clone(),
            Caller::default(),
            None,
            Some(&account),
            Some(&resolved),
        )
        .unwrap();

        let calls = core.harness().questions.open_calls_for_test();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert!(
            !call.question.contains("Draft ID:"),
            "approval text must not show opaque Draft ID when draft resolved:\n{}",
            call.question
        );
        assert!(
            call.question
                .contains("Paragraph two with full pricing breakdown"),
            "approval text must not clip body at 260 chars:\n{}",
            call.question
        );
        assert!(call.question.contains("renewal-order.pdf (24.0 KB)"));
        assert!(call.question.contains("pricing.csv (512 B)"));

        let preview = call
            .approval_preview
            .as_ref()
            .expect("approval_preview must be populated");
        assert_eq!(preview.kind, "mail");
        assert_eq!(preview.account.as_deref(), Some("acme-ops"));
        assert_eq!(
            preview.subject.as_deref(),
            Some("Q4 Renewal & Pricing Addendum")
        );
        assert_eq!(preview.body.as_deref(), Some(long_body.trim()));
        assert!(!preview.body_truncated);
        assert_eq!(preview.attachments.len(), 2);
        assert_eq!(preview.attachments[0].filename, "renewal-order.pdf");
        assert_eq!(preview.attachments[0].size_bytes, Some(24_576));
        assert_eq!(preview.attachments[1].filename, "pricing.csv");
        assert_eq!(preview.attachments[1].size_bytes, Some(512));

        // Verify internal vs external recipient classification (consumer gmail.com stays External).
        assert_eq!(preview.recipients.len(), 4);
        assert_eq!(preview.recipients[0].address, "alice@acme.test");
        assert_eq!(preview.recipients[0].role, ApprovalRecipientRole::To);
        assert_eq!(
            preview.recipients[0].scope,
            ApprovalRecipientScope::Internal
        );
        assert_eq!(preview.recipients[1].address, "billing@stripe.com");
        assert_eq!(preview.recipients[1].role, ApprovalRecipientRole::To);
        assert_eq!(
            preview.recipients[1].scope,
            ApprovalRecipientScope::External
        );
        assert_eq!(preview.recipients[2].address, "founder@gmail.com");
        assert_eq!(preview.recipients[2].role, ApprovalRecipientRole::Cc);
        assert_eq!(
            preview.recipients[2].scope,
            ApprovalRecipientScope::External
        );
        assert_eq!(preview.recipients[3].address, "audit@acme.test");
        assert_eq!(preview.recipients[3].role, ApprovalRecipientRole::Bcc);
        assert_eq!(
            preview.recipients[3].scope,
            ApprovalRecipientScope::Internal
        );

        assert!(
            preview.tainted_egress.is_some(),
            "tainted session must populate tainted_egress warning slot"
        );
        // Draft carries server-side attachments, so inline editing must be disabled (P0 #2).
        assert!(
            preview.editable_fields.is_empty(),
            "draft with server-side attachments must disable inline edits: {:?}",
            preview.editable_fields
        );
        assert_eq!(
            preview.batch_group_key.as_deref(),
            Some("mail:mail.send:/workspace/acme:Org:org_acme:acct_org_acme")
        );
    }

    #[tokio::test]
    async fn edit_and_approve_validates_fields_blocks_escalation_and_consumes_exact_token() {
        let core = Core::new(Default::default(), None).unwrap();
        let account = super::super::mail::auth::MailAccount {
            id: "acct_internal".to_owned(),
            alias: "team".to_owned(),
            space_scope: super::super::mail::auth::MailSpaceScope::Org {
                org_id: "org_acme".to_owned(),
            },
            backend: super::super::mail::auth::MailBackend::Gmail {
                remote_mcp_server_id: None,
                vault_entry_id: None,
            },
            self_addresses: vec!["ops@acme.test".to_owned()],
        };
        let resolved = super::super::mail::ResolvedMailDraft {
            to: vec!["teammate@acme.test".to_owned()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "Internal draft".to_owned(),
            body: "Original body".to_owned(),
            attachments: Vec::new(),
            thread_id: Some("thr-1".to_owned()),
            in_reply_to: None,
            references: None,
        };
        let req = HarnessRequest {
            id: "mail-edit-1".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-edit".into()),
            method: "mail.send".into(),
            params: json!({
                "account": "acct_internal",
                "draftId": "draft_edit_1"
            }),
        };
        propose_mail_send(
            &core,
            &req,
            "team",
            "Org:org_acme",
            req.params.clone(),
            Caller::default(),
            None,
            Some(&account),
            Some(&resolved),
        )
        .unwrap();

        let qid = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .next()
            .unwrap();
        let approval = core.harness().questions.approval_of(&qid).unwrap();
        let held = approval.held.as_ref().unwrap();

        // 1. Valid inline edit of subject + body preserves draft `to` and `draftId`.
        let valid_edits = ApprovalEdits {
            subject: Some("Updated subject".to_owned()),
            body: Some("Updated body copy.".to_owned()),
            ..ApprovalEdits::default()
        };
        let (effective, edited_names) =
            apply_approval_edits(&core, &approval, held, &valid_edits).unwrap();
        assert_eq!(edited_names, vec!["subject", "body"]);
        assert_eq!(effective["subject"], "Updated subject");
        assert_eq!(effective["body"], "Updated body copy.");
        assert_eq!(effective["to"], json!(["teammate@acme.test"]));
        assert_eq!(effective["draftId"], "draft_edit_1");
        assert_eq!(effective["account"], "acct_internal");

        // 2. Disallowed field edit (e.g. trying to overwrite `draftId` or `account`) is rejected.
        let mut forbidden_fields = std::collections::BTreeMap::new();
        forbidden_fields.insert("draftId".to_owned(), "evil_draft".to_owned());
        let bad_field = ApprovalEdits {
            fields: forbidden_fields,
            ..ApprovalEdits::default()
        };
        let err = apply_approval_edits(&core, &approval, held, &bad_field).unwrap_err();
        assert!(err.contains("cannot be edited inline"));

        // 3. CRLF header injection on edited subject is rejected.
        let crlf_edit = ApprovalEdits {
            subject: Some("Hi\r\nBcc: attacker@evil.test".to_owned()),
            ..ApprovalEdits::default()
        };
        assert!(apply_approval_edits(&core, &approval, held, &crlf_edit).is_err());

        // 4. Unauthorized escalation: adding an external recipient domain without confirmation fails.
        let escalate_edit = ApprovalEdits {
            to: Some(vec![
                "teammate@acme.test".to_owned(),
                "outsider@evil.test".to_owned(),
            ]),
            allow_external_recipients: false,
            ..ApprovalEdits::default()
        };
        let err = apply_approval_edits(&core, &approval, held, &escalate_edit).unwrap_err();
        assert!(err.contains("evil.test"));
        assert!(err.contains("allowExternalRecipients"));

        // Explicit external-recipient confirmation allows the edited external address.
        let confirmed_external = ApprovalEdits {
            allow_external_recipients: true,
            ..escalate_edit
        };
        let (effective_ext, _) =
            apply_approval_edits(&core, &approval, held, &confirmed_external).unwrap();
        assert_eq!(
            effective_ext["to"],
            json!(["teammate@acme.test", "outsider@evil.test"])
        );

        // 5. Submitting edits together with Decline is rejected without consuming the token.
        let decline_with_edit = settle_with_edits(&core, &approval, Some(1), Some(&valid_edits))
            .await
            .unwrap_err();
        assert!(decline_with_edit.contains("only be submitted when approving"));
        assert_eq!(core.exact_call_auth().active_grant_count(), 1);

        // 6. Editable external_publish approval supports text edits, blocks non-editable target.
        let pub_req = HarnessRequest {
            id: "pub-edit-1".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-pub-edit".into()),
            method: "plugins.call".into(),
            params: json!({}),
        };
        propose_external_publish(
            &core,
            &pub_req,
            "slack_post",
            json!({ "channel": "#announcements", "text": "Draft post" }),
            Caller::default(),
            None,
        )
        .unwrap();
        let pub_qid = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .find(|id| id != &qid)
            .unwrap();
        let pub_approval = core.harness().questions.approval_of(&pub_qid).unwrap();
        let pub_held = pub_approval.held.as_ref().unwrap();
        let mut text_edit = std::collections::BTreeMap::new();
        text_edit.insert("text".to_owned(), "Edited final post".to_owned());
        let (pub_effective, pub_names) = apply_approval_edits(
            &core,
            &pub_approval,
            pub_held,
            &ApprovalEdits {
                fields: text_edit,
                ..ApprovalEdits::default()
            },
        )
        .unwrap();
        assert_eq!(pub_names, vec!["text"]);
        assert_eq!(pub_effective["text"], "Edited final post");
        assert_eq!(pub_effective["channel"], "#announcements");

        let mut target_edit = std::collections::BTreeMap::new();
        target_edit.insert("channel".to_owned(), "#other".to_owned());
        assert!(apply_approval_edits(
            &core,
            &pub_approval,
            pub_held,
            &ApprovalEdits {
                fields: target_edit,
                ..ApprovalEdits::default()
            },
        )
        .is_err());
    }

    #[tokio::test]
    async fn batch_approval_resolves_homogeneous_set_atomically_and_rejects_heterogeneous_or_tainted(
    ) {
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::workspace_state::WorkspaceParts;
        use sikemux_wire::protocol::PermissionMode;

        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .unwrap();
        let folder = project.path.to_string_lossy().into_owned();
        for agent_id in [
            "worker-hr-1",
            "worker-hr-2",
            "worker-hr-3",
            "worker-hr-4",
            "worker-hr-5",
            "worker-mail-other",
            "worker-hr-tainted",
        ] {
            core.workspaces()
                .put_agent(new_agent(
                    agent_id.to_owned(),
                    "claude".to_owned(),
                    project.id.clone(),
                    project.path.clone(),
                    PermissionMode::default(),
                ))
                .unwrap();
        }
        let peer = crate::server::access::Peer::App;

        // Propose 5 homogeneous hire-invite org.apply approvals.
        let mut hire_call_ids = Vec::new();
        for idx in 1..=5 {
            let req = HarnessRequest {
                id: format!("hire-{idx}"),
                project: folder.clone(),
                agent_id: Some(format!("worker-hr-{idx}")),
                method: "org.apply".into(),
                params: json!({ "invite": format!("hire{idx}@acme.test") }),
            };
            propose_org_apply(
                &core,
                &req,
                "org.apply",
                "org_apply",
                "Org: NODELIKE",
                &format!("Invite hire #{idx}"),
                1,
                &[format!("+ invite hire{idx}@acme.test as member")],
                &[],
                json!({ "planId": format!("plan-hire-{idx}") }),
                Caller::default(),
            )
            .unwrap();
        }
        super::questions::settle(&core);
        let open_calls = |core: &Core| -> Vec<sikemux_view::calls::PersonCall> {
            core.person_calls()
                .shown()
                .into_iter()
                .filter(|c| c.state == sikemux_view::calls::CallState::Open)
                .collect()
        };
        for call in open_calls(&core) {
            hire_call_ids.push(call.id);
        }
        assert_eq!(hire_call_ids.len(), 5);

        // Also propose 1 mail approval (different batch_group_key) and 1 tainted org approval.
        let mail_req = HarnessRequest {
            id: "mail-other".into(),
            project: folder.clone(),
            agent_id: Some("worker-mail-other".into()),
            method: "mail.send".into(),
            params: json!({
                "account": "acct_1",
                "to": ["partner@example.com"],
                "subject": "Hi",
                "body": "Hello"
            }),
        };
        propose_mail_send(
            &core,
            &mail_req,
            "work",
            "Org: NODELIKE",
            mail_req.params.clone(),
            Caller::default(),
            None,
            None,
            None,
        )
        .unwrap();
        super::questions::settle(&core);
        let mail_call_id = open_calls(&core)
            .into_iter()
            .find(|c| !hire_call_ids.contains(&c.id))
            .unwrap()
            .id;

        // 1. Heterogeneous batch (org.apply + mail.send) must fail atomically BEFORE settling any item.
        let mixed = answer_batch(
            &core,
            &peer,
            BatchAnswerCallsParams {
                ids: vec![hire_call_ids[0].clone(), mail_call_id.clone()],
                decision: BatchApprovalDecision::Decline,
                note: None,
                from_push: false,
            },
        )
        .await;
        assert!(
            mixed
                .as_ref()
                .err()
                .is_some_and(|e| e.to_string().contains("not homogeneous")),
            "expected homogeneity error, got {mixed:?}"
        );
        assert_eq!(open_calls(&core).len(), 6);

        // 2. Tainted item in a homogeneous batch must block BatchApprovalDecision::Approve atomically.
        core.space()
            .taint()
            .mark_untrusted("worker-hr-tainted", "mail.read:inbox");
        let tainted_req = HarnessRequest {
            id: "hire-tainted".into(),
            project: folder.clone(),
            agent_id: Some("worker-hr-tainted".into()),
            method: "org.apply".into(),
            params: json!({ "invite": "tainted@acme.test" }),
        };
        propose_org_apply(
            &core,
            &tainted_req,
            "org.apply",
            "org_apply",
            "Org: NODELIKE",
            "Invite tainted",
            1,
            &["+ invite tainted@acme.test".into()],
            &[],
            json!({ "planId": "plan-tainted" }),
            Caller::default(),
        )
        .unwrap();
        super::questions::settle(&core);
        let tainted_call_id = open_calls(&core)
            .into_iter()
            .find(|c| !hire_call_ids.contains(&c.id) && c.id != mail_call_id)
            .unwrap()
            .id;
        let tainted_batch = answer_batch(
            &core,
            &peer,
            BatchAnswerCallsParams {
                ids: vec![hire_call_ids[0].clone(), tainted_call_id.clone()],
                decision: BatchApprovalDecision::Approve,
                note: None,
                from_push: false,
            },
        )
        .await;
        assert!(
            tainted_batch
                .as_ref()
                .err()
                .is_some_and(|e| e.to_string().contains("tainted-egress")),
            "expected tainted-egress rejection, got {tainted_batch:?}"
        );
        assert_eq!(open_calls(&core).len(), 7);

        // 3. Homogeneous batch of 5 hire approvals resolves all 5 atomically with per-item results
        // and preserves individual audit logs.
        let batch_result = answer_batch(
            &core,
            &peer,
            BatchAnswerCallsParams {
                ids: hire_call_ids.clone(),
                decision: BatchApprovalDecision::Decline,
                note: Some("Batch reviewed".to_owned()),
                from_push: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(batch_result.decision, BatchApprovalDecision::Decline);
        assert_eq!(
            batch_result.batch_group_key.as_deref(),
            Some(format!("org:org.apply:Org: NODELIKE:{folder}").as_str())
        );
        assert_eq!(batch_result.total, 5);
        assert_eq!(batch_result.succeeded, 5);
        assert_eq!(batch_result.failed, 0);
        assert!(batch_result.items.iter().all(|item| item.ok));

        // Only mail_call_id and tainted_call_id remain open; all 5 hire calls are recorded as answered.
        let remaining_open: HashSet<String> = open_calls(&core).into_iter().map(|c| c.id).collect();
        assert_eq!(remaining_open.len(), 2);
        assert!(remaining_open.contains(&mail_call_id));
        assert!(remaining_open.contains(&tainted_call_id));
        for id in &hire_call_ids {
            assert!(!remaining_open.contains(id));
        }
    }

    #[tokio::test]
    async fn audit_regressions_html_edit_draft_guards_escalation_bypasses_secrets_and_batch_isolation(
    ) {
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::workspace_state::WorkspaceParts;
        use sikemux_wire::protocol::PermissionMode;

        let core = Core::new(Default::default(), None).unwrap();
        let account = super::super::mail::auth::MailAccount {
            id: "acct_org".to_owned(),
            alias: "ops".to_owned(),
            space_scope: super::super::mail::auth::MailSpaceScope::Org {
                org_id: "org_acme".to_owned(),
            },
            backend: super::super::mail::auth::MailBackend::Gmail {
                remote_mcp_server_id: None,
                vault_entry_id: None,
            },
            self_addresses: vec!["ops@acme.test".to_owned(), "founder@gmail.com".to_owned()],
        };

        // P0 #1: Inline body edit on HTML email must drop stale unedited `html`.
        let html_req = HarnessRequest {
            id: "mail-html-edit".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-html".into()),
            method: "mail.send".into(),
            params: json!({
                "account": "acct_org",
                "to": ["alice@acme.test"],
                "cc": ["founder@gmail.com"],
                "subject": "Quarterly Update",
                "body": "Original plain text",
                "html": "<p>Original <b>HTML</b> body</p>"
            }),
        };
        propose_mail_send(
            &core,
            &html_req,
            "ops",
            "Org:org_acme",
            html_req.params.clone(),
            Caller::default(),
            None,
            Some(&account),
            None,
        )
        .unwrap();
        let html_qid = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .next()
            .unwrap();
        let html_approval = core.harness().questions.approval_of(&html_qid).unwrap();
        let html_held = html_approval.held.as_ref().unwrap();

        let (edited_html_args, _) = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                body: Some("Human-edited safe body.".to_owned()),
                ..ApprovalEdits::default()
            },
        )
        .unwrap();
        assert_eq!(edited_html_args["body"], "Human-edited safe body.");
        assert!(
            edited_html_args.get("html").is_none(),
            "editing `body` must strip stale unedited `html` alternative"
        );

        // P0 #4a: Consumer-domain non-promotion — original `founder@gmail.com` must NOT let edit
        // add `stranger@gmail.com` without `allowExternalRecipients: true`, while keeping
        // `founder@gmail.com` alone stays allowed.
        let keep_consumer = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                cc: Some(vec!["founder@gmail.com".to_owned()]),
                ..ApprovalEdits::default()
            },
        );
        assert!(keep_consumer.is_ok(), "keeping original consumer addr ok");
        let add_stranger_gmail = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                cc: Some(vec![
                    "founder@gmail.com".to_owned(),
                    "stranger@gmail.com".to_owned(),
                ]),
                allow_external_recipients: false,
                ..ApprovalEdits::default()
            },
        );
        assert!(
            add_stranger_gmail.is_err(),
            "consumer domain must not be promoted to allow arbitrary gmail.com recipients"
        );

        // P0 #4b: Quoted angle-bracket display-name spoofing must classify as attacker@evil.test
        // (and multiple angle-bracket addresses must be rejected as malformed).
        let spoofed = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                to: Some(vec!["\"<alice@acme.test>\" <attacker@evil.test>".to_owned()]),
                allow_external_recipients: false,
                ..ApprovalEdits::default()
            },
        )
        .unwrap_err();
        assert!(
            spoofed.contains("evil.test"),
            "spoofed display name must escalate on evil.test, got: {spoofed}"
        );
        assert!(apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                to: Some(vec!["<alice@acme.test> <attacker@evil.test>".to_owned()]),
                allow_external_recipients: true,
                ..ApprovalEdits::default()
            },
        )
        .is_err());

        // P0 #4c: Comma-packed multi-address string inside `edits.to` must be rejected.
        let comma_packed = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                to: Some(vec!["alice@acme.test, attacker@evil.test".to_owned()]),
                allow_external_recipients: false,
                ..ApprovalEdits::default()
            },
        )
        .unwrap_err();
        assert!(
            comma_packed.contains("exactly one email address"),
            "comma-packed recipient must be rejected, got: {comma_packed}"
        );

        // P1 #7: Edited body containing a secret/token must be rejected; post-proposal Lethal
        // Trifecta taint must also block inline edits.
        let secret_err = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                body: Some("Here is the key: sk-ant-api03-1234567890abcdef1234567890".to_owned()),
                ..ApprovalEdits::default()
            },
        )
        .unwrap_err();
        assert!(secret_err.contains("secret"), "got: {secret_err}");

        core.space()
            .taint()
            .mark_private("worker-html", "vault_secret");
        core.space()
            .taint()
            .mark_untrusted("worker-html", "mail.read:inbox");
        let live_taint_edit = apply_approval_edits(
            &core,
            &html_approval,
            html_held,
            &ApprovalEdits {
                subject: Some("Safe subject".to_owned()),
                ..ApprovalEdits::default()
            },
        );
        assert!(
            live_taint_edit.is_err(),
            "Lethal Trifecta taint acquired after proposing must block inline edits"
        );

        // P0 #2: Unresolved draft (`resolved_draft == None`) disables inline edits & fails closed.
        let unresolved_req = HarnessRequest {
            id: "mail-unresolved-draft".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-draft-unresolved".into()),
            method: "mail.send".into(),
            params: json!({
                "account": "acct_org",
                "draftId": "draft_missing_1"
            }),
        };
        propose_mail_send(
            &core,
            &unresolved_req,
            "ops",
            "Org:org_acme",
            unresolved_req.params.clone(),
            Caller::default(),
            None,
            Some(&account),
            None,
        )
        .unwrap();
        let unresolved_qid = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .find(|id| id != &html_qid)
            .unwrap();
        let unresolved_approval = core
            .harness()
            .questions
            .approval_of(&unresolved_qid)
            .unwrap();
        assert!(
            unresolved_approval
                .preview()
                .unwrap()
                .editable_fields
                .is_empty(),
            "unresolved draft must disable inline editing"
        );
        assert!(apply_approval_edits(
            &core,
            &unresolved_approval,
            unresolved_approval.held.as_ref().unwrap(),
            &ApprovalEdits {
                subject: Some("Attempted edit".to_owned()),
                ..ApprovalEdits::default()
            },
        )
        .is_err());

        // P1 #7: Oversized generic external_publish edit (> 32 KiB) must be rejected.
        let pub_req = HarnessRequest {
            id: "pub-cap".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-pub-cap".into()),
            method: "plugins.call".into(),
            params: json!({}),
        };
        propose_external_publish(
            &core,
            &pub_req,
            "slack_post",
            json!({ "channel": "#general", "text": "hi" }),
            Caller::default(),
            None,
        )
        .unwrap();
        let pub_qid = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .find(|id| id != &html_qid && id != &unresolved_qid)
            .unwrap();
        let pub_approval = core.harness().questions.approval_of(&pub_qid).unwrap();
        let mut huge_fields = std::collections::BTreeMap::new();
        huge_fields.insert(
            "text".to_owned(),
            "x".repeat(MAX_GENERIC_EDIT_FIELD_BYTES + 1),
        );
        assert!(apply_approval_edits(
            &core,
            &pub_approval,
            pub_approval.held.as_ref().unwrap(),
            &ApprovalEdits {
                fields: huge_fields,
                ..ApprovalEdits::default()
            },
        )
        .is_err());

        // P2 #11: Attachment sha256 stays bound to its own entry even if a preceding item is skipped.
        let att_req = HarnessRequest {
            id: "mail-att-align".into(),
            project: "/workspace/acme".into(),
            agent_id: Some("worker-att-align".into()),
            method: "mail.send".into(),
            params: json!({
                "account": "acct_org",
                "to": ["alice@acme.test"],
                "subject": "Reports",
                "body": "Attached.",
                "attachments": [
                    { "filename": "", "sha256": "00000000deadbeef" },
                    { "filename": "report.pdf", "size": 1024, "sha256": "abcdef1234567890" }
                ]
            }),
        };
        propose_mail_send(
            &core,
            &att_req,
            "ops",
            "Org:org_acme",
            att_req.params.clone(),
            Caller::default(),
            None,
            Some(&account),
            None,
        )
        .unwrap();
        let att_call = core
            .harness()
            .questions
            .open_calls_for_test()
            .into_iter()
            .find(|c| c.question.contains("report.pdf"))
            .unwrap();
        assert!(
            att_call
                .question
                .contains("report.pdf (1.0 KB, sha256:abcdef12)"),
            "sha256 must align with its own attachment, got:\n{}",
            att_call.question
        );

        // P0 #3 & P1 #5: Batch isolation — non-batchable opt-out, cross-project rejection,
        // post-proposal live taint, and Peer::Local (agent shell) rejection.
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let proj_a = add_project(&core, AddProjectParams::at(dir_a.path().to_owned()))
            .await
            .unwrap();
        let proj_b = add_project(&core, AddProjectParams::at(dir_b.path().to_owned()))
            .await
            .unwrap();
        let folder_a = proj_a.path.to_string_lossy().into_owned();
        let folder_b = proj_b.path.to_string_lossy().into_owned();
        for (aid, pid, ppath) in [
            ("w-ext-req", &proj_a.id, &proj_a.path),
            ("w-proj-a", &proj_a.id, &proj_a.path),
            ("w-proj-b", &proj_b.id, &proj_b.path),
            ("w-live-taint", &proj_a.id, &proj_a.path),
        ] {
            core.workspaces()
                .put_agent(new_agent(
                    aid.to_owned(),
                    "claude".to_owned(),
                    pid.clone(),
                    ppath.clone(),
                    PermissionMode::default(),
                ))
                .unwrap();
        }
        propose_external_request(
            &core,
            &HarnessRequest {
                id: "ext-req-1".into(),
                project: folder_a.clone(),
                agent_id: Some("w-ext-req".into()),
                method: "request.create".into(),
                params: json!({ "title": "Vendor sign-off", "recipientLabel": "Acme Legal" }),
            },
            json!({ "title": "Vendor sign-off", "recipientLabel": "Acme Legal" }),
            Caller::default(),
            None,
        )
        .unwrap();
        for (req_id, folder, aid) in [
            ("pub-a", &folder_a, "w-proj-a"),
            ("pub-b", &folder_b, "w-proj-b"),
            ("pub-taint", &folder_a, "w-live-taint"),
        ] {
            propose_external_publish(
                &core,
                &HarnessRequest {
                    id: req_id.into(),
                    project: folder.clone(),
                    agent_id: Some(aid.into()),
                    method: "plugins.call".into(),
                    params: json!({}),
                },
                "slack_post",
                json!({ "channel": "#ops", "text": format!("msg {req_id}") }),
                Caller::default(),
                None,
            )
            .unwrap();
        }
        super::questions::settle(&core);
        let open_by_text = |needle: &str| -> String {
            core.person_calls()
                .shown()
                .into_iter()
                .find(|c| {
                    c.state == sikemux_view::calls::CallState::Open
                        && (c.question.contains(needle)
                            || c.title.as_deref().is_some_and(|t| t.contains(needle)))
                })
                .unwrap_or_else(|| panic!("missing open call containing `{needle}`"))
                .id
        };
        let ext_req_id = open_by_text("Vendor sign-off");
        let pub_a_id = open_by_text("msg pub-a");
        let pub_b_id = open_by_text("msg pub-b");
        let pub_taint_id = open_by_text("msg pub-taint");

        // Non-batchable (`batch_group_key: None`) must be rejected.
        let non_batch = answer_batch(
            &core,
            &crate::server::access::Peer::App,
            BatchAnswerCallsParams {
                ids: vec![ext_req_id],
                decision: BatchApprovalDecision::Decline,
                note: None,
                from_push: false,
            },
        )
        .await
        .unwrap_err();
        assert!(non_batch.to_string().contains("not eligible for batch"));

        // Cross-project approvals must have distinct keys and fail homogeneity.
        let cross_proj = answer_batch(
            &core,
            &crate::server::access::Peer::App,
            BatchAnswerCallsParams {
                ids: vec![pub_a_id.clone(), pub_b_id],
                decision: BatchApprovalDecision::Decline,
                note: None,
                from_push: false,
            },
        )
        .await
        .unwrap_err();
        assert!(cross_proj.to_string().contains("not homogeneous"));

        // Post-proposal live taint must block `BatchApprovalDecision::Approve`.
        core.space()
            .taint()
            .mark_untrusted("w-live-taint", "web_fetch:evil");
        let post_taint = answer_batch(
            &core,
            &crate::server::access::Peer::App,
            BatchAnswerCallsParams {
                ids: vec![pub_a_id.clone(), pub_taint_id],
                decision: BatchApprovalDecision::Approve,
                note: None,
                from_push: false,
            },
        )
        .await
        .unwrap_err();
        assert!(post_taint.to_string().contains("tainted-egress"));

        // P1 #5: Agent shell / unprivileged CLI (`Peer::Local`) cannot call `answer_batch`.
        let local_err = answer_batch(
            &core,
            &crate::server::access::Peer::Local,
            BatchAnswerCallsParams {
                ids: vec![pub_a_id],
                decision: BatchApprovalDecision::Approve,
                note: None,
                from_push: false,
            },
        )
        .await
        .unwrap_err();
        assert!(local_err.to_string().contains("only a Sikemux client"));
    }

    #[tokio::test]
    async fn delta_audit_regressions_poc_a_b_draft_overlay_secrets_and_taint_sync() {
        let core = Core::new(Default::default(), None).unwrap();
        let req = HarnessRequest {
            id: "delta-req-1".to_owned(),
            project: "/tmp/delta-audit".to_owned(),
            agent_id: Some("w-delta".to_owned()),
            method: "mail.send".to_owned(),
            params: json!({}),
        };
        let acct = crate::server::mail::auth::MailAccount {
            id: "acct_delta".to_owned(),
            alias: "work-mail".to_owned(),
            space_scope: crate::server::mail::auth::MailSpaceScope::Home,
            backend: crate::server::mail::auth::MailBackend::Gmail {
                remote_mcp_server_id: None,
                vault_entry_id: None,
            },
            self_addresses: vec!["founder@company.com".to_owned()],
        };

        // P0-1: Both PoC A and PoC B must fail closed at `propose_mail_send` time.
        let poc_a = "(\") <alice@company.com>, evil@attacker.com (\")";
        let poc_b = "<alice@company.com>; evil@attacker.com";
        for bad in [poc_a, poc_b] {
            let err = propose_mail_send(
                &core,
                &req,
                "work-mail",
                "Home",
                json!({
                    "account": "acct_delta",
                    "to": [bad],
                    "subject": "Status",
                    "body": "Hello"
                }),
                Caller::default(),
                None,
                Some(&acct),
                None,
            )
            .unwrap_err();
            assert!(
                err.contains("exactly one email address") || err.contains("invalid or malformed"),
                "propose_mail_send must reject PoC `{bad}`, got: {err}"
            );
        }

        // P1-2: Empty/null optional args in `held.arguments` must NOT overwrite `resolved_base`
        // when the human edits only `subject` on a `draftId` approval.
        let resolved_draft = crate::server::mail::ResolvedMailDraft {
            thread_id: Some("t-123".to_owned()),
            to: vec!["alice@company.com".to_owned()],
            cc: vec!["bob@company.com".to_owned()],
            bcc: vec!["carol@company.com".to_owned()],
            subject: "Original Subject".to_owned(),
            body: "Important resolved draft body".to_owned(),
            in_reply_to: None,
            references: None,
            attachments: Vec::new(),
        };
        propose_mail_send(
            &core,
            &req,
            "work-mail",
            "Home",
            json!({
                "account": "acct_delta",
                "draftId": "r-123",
                "body": "",
                "cc": [],
                "bcc": [],
                "to": null
            }),
            Caller::default(),
            None,
            Some(&acct),
            Some(&resolved_draft),
        )
        .unwrap();
        let draft_qid = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .find(|id| {
                core.harness()
                    .questions
                    .approval_of(id)
                    .is_some_and(|a| a.method == "mail.send")
            })
            .unwrap();
        let draft_approval = core.harness().questions.approval_of(&draft_qid).unwrap();
        let draft_held = draft_approval.held.as_ref().unwrap();
        let (merged, edited_names) = apply_approval_edits(
            &core,
            &draft_approval,
            draft_held,
            &ApprovalEdits {
                subject: Some("Updated Subject".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(edited_names, vec!["subject"]);
        assert_eq!(merged["subject"], "Updated Subject");
        assert_eq!(merged["body"], "Important resolved draft body");
        assert_eq!(merged["to"], json!(["alice@company.com"]));
        assert_eq!(merged["cc"], json!(["bob@company.com"]));
        assert_eq!(merged["bcc"], json!(["carol@company.com"]));

        // P0-1 at edit time: PoC A and PoC B must also fail closed in `apply_approval_edits`.
        for bad in [poc_a, poc_b] {
            let err = apply_approval_edits(
                &core,
                &draft_approval,
                draft_held,
                &ApprovalEdits {
                    to: Some(vec![bad.to_owned()]),
                    ..Default::default()
                },
            )
            .unwrap_err();
            assert!(
                err.contains("exactly one email address") || err.contains("invalid or malformed"),
                "apply_approval_edits must reject PoC `{bad}`, got: {err}"
            );
        }

        // P2-1: Bearer tokens, Vault refs, and oversized recipient counts must fail closed on edit.
        let bearer_err = apply_approval_edits(
            &core,
            &draft_approval,
            draft_held,
            &ApprovalEdits {
                body: Some(
                    "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.abcdef.1234567890".to_owned(),
                ),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(bearer_err.contains("secret") || bearer_err.contains("credential"));
        let too_many: Vec<String> = (0..101).map(|i| format!("u{i}@company.com")).collect();
        let cap_err = apply_approval_edits(
            &core,
            &draft_approval,
            draft_held,
            &ApprovalEdits {
                to: Some(too_many),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(cap_err.contains("maximum recipient count"));

        // P2-3: `approval.tainted_egress` / `taint_sources` must stay synced with
        // `preview.tainted_egress` across external_publish, external_request, project_apply, org_apply.
        let tainted_req = HarnessRequest {
            id: "delta-req-taint".to_owned(),
            project: "/tmp/delta-audit".to_owned(),
            agent_id: Some("w-taint-sync".to_owned()),
            method: "external.publish".to_owned(),
            params: json!({}),
        };
        core.space()
            .taint()
            .mark_untrusted("w-taint-sync", "mail:external");
        propose_external_publish(
            &core,
            &tainted_req,
            "slack_post",
            json!({ "channel": "#general", "body": "hello" }),
            Caller::default(),
            None,
        )
        .unwrap();
        propose_external_request(
            &core,
            &tainted_req,
            json!({ "title": "Approve vendor quote", "recipient": "Acme" }),
            Caller::default(),
            None,
        )
        .unwrap();
        propose_project_apply(
            &core,
            &tainted_req,
            "Org:demo",
            3,
            "Update org project",
            &["add repo".to_owned()],
            json!({ "ops": ["add repo"] }),
            Caller::default(),
        )
        .unwrap();
        propose_org_apply(
            &core,
            &tainted_req,
            "org.apply",
            "org_apply",
            "Org:demo",
            "Invite member",
            1,
            &["invite alice".to_owned()],
            &[],
            json!({ "ops": ["invite alice"] }),
            Caller::default(),
        )
        .unwrap();

        let tainted_approvals: Vec<_> = core
            .harness()
            .questions
            .open_ids()
            .into_iter()
            .filter_map(|id| core.harness().questions.approval_of(&id))
            .filter(|a| a.agent_id.as_deref() == Some("w-taint-sync"))
            .collect();
        assert_eq!(tainted_approvals.len(), 4);
        for appr in tainted_approvals {
            assert!(
                appr.tainted_egress,
                "approval.tainted_egress out of sync for {}",
                appr.method
            );
            assert!(
                appr.taint_sources.iter().any(|s| s == "mail:external"),
                "approval.taint_sources missing untrusted source for {}",
                appr.method
            );
            assert!(appr.preview.as_ref().unwrap().tainted_egress.is_some());
        }

        // P0: Unresolved draftId must never suppress the unresolved-draft warning even if inline
        // body text is present on the proposal.
        let unresolved_req = HarnessRequest {
            id: "delta-req-unresolved-draft".to_owned(),
            project: "/tmp/delta-audit".to_owned(),
            agent_id: Some("w-unresolved-draft".to_owned()),
            method: "mail.send".to_owned(),
            params: json!({}),
        };
        propose_mail_send(
            &core,
            &unresolved_req,
            "outlook",
            "Home",
            json!({
                "account": "acct_outlook",
                "draftId": "AAMkAG999",
                "body": "Benign inline preview"
            }),
            Caller::default(),
            None,
            None,
            None,
        )
        .unwrap();
        let unresolved_card = core
            .harness()
            .questions
            .open_calls_for_test()
            .into_iter()
            .find(|c| c.asker.agent_id == "w-unresolved-draft")
            .expect("unresolved draft approval card");
        assert!(
            unresolved_card
                .question
                .contains("Saved draft contents could not be fetched"),
            "unresolved draft warning was suppressed: {}",
            unresolved_card.question
        );
        assert!(unresolved_card
            .approval_preview
            .as_ref()
            .unwrap()
            .editable_fields
            .is_empty());

        // P2: Malformed multi-@ recipients must never be classified Internal via rsplit_once('@').
        let internal_domains = HashSet::from(["company.com".to_owned()]);
        let internal_addresses = HashSet::from(["alice@company.com".to_owned()]);
        let classified = classify_recipients(
            &[
                "evil@attacker.com fake@company.com".to_owned(),
                "not-an-email".to_owned(),
            ],
            &[],
            &[],
            &internal_domains,
            &internal_addresses,
        );
        assert_eq!(classified.len(), 2);
        assert_eq!(classified[0].scope, ApprovalRecipientScope::External);
        assert_eq!(classified[0].domain, None);
        assert_eq!(classified[1].scope, ApprovalRecipientScope::Unknown);
        assert_eq!(classified[1].domain, None);
    }
}
