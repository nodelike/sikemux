use std::sync::Arc;

use sikemux_fold::REPORT_OPENING;
use sikemux_view::chat::FailureKind;

use super::super::connection::blocking;
use super::super::follow::{self, TerminalAnswer};
use super::super::hosts::spawn as elsewhere;
use super::super::messages;
use super::super::Core;
use super::Ending;
use crate::acp::failure::{
    out_of_usage, sounds_auth_required, standalone_auth_wall, standalone_usage_limit_wall,
    PAUSED_FOR_AGENTS,
};
use crate::agent_accounts::by_hand;
use crate::server::activity::ActivityCore;
use crate::server::agent_now::AgentNowCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};

const MAX_REPORT_BYTES: usize = 6 * 1024;
const CALM_QUOTE_CHARS: usize = 200;

fn record_worker_done_for_chief(core: &Core, lead: &str) {
    if !core.workspaces().is_chief(lead) {
        return;
    }
    let harness = core
        .workspaces()
        .agent(lead)
        .map(|agent| agent.provider)
        .unwrap_or_else(|| "all".to_owned());
    core.activity_log().record_worker_done(&harness);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FinishedWall {
    UsageLimit,
    AuthRequired,
}

fn failure_kind_fallback(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::SignIn => "auth required",
        FailureKind::Limit => "usage limit reached",
        FailureKind::Payment => "payment required",
        FailureKind::Network => "lost connection",
        FailureKind::Other | FailureKind::Unknown => "failed",
    }
}

/// Resolves a structured `inbox.ending().problem` into `(reason, kind)` when either a non-empty
/// message or a structured `FailureKind` is present, so `handle_grouped_ending`, `report`,
/// `clean_done`, `calm`, and `quiet` agree on every `Ending::Finished` failure.
fn ended_problem_summary(core: &Core, worker: &str) -> Option<(String, Option<FailureKind>)> {
    let problem = core
        .inbox()
        .ending(worker)
        .and_then(|ended| ended.problem)?;
    let kind = problem.kind;
    let said = problem.said.trim();
    if !said.is_empty() {
        let reason = if kind == Some(FailureKind::SignIn) && !sounds_auth_required(said) {
            format!("auth required: {}", crate::text::one_line(said))
        } else {
            said.to_owned()
        };
        Some((reason, kind))
    } else {
        kind.map(|k| (failure_kind_fallback(k).to_owned(), Some(k)))
    }
}

/// Only unstructured (non-native PTY) turns can emit a raw provider error wall via
/// `Ending::Finished`. Native chats always report auth/limit failures through structured
/// `Ending::Failed` / `Ending::Gone` / `inbox().ending().problem`.
fn finished_wall_failure(has_native_chat: bool, said: &str) -> Option<FinishedWall> {
    if has_native_chat {
        return None;
    }
    if standalone_usage_limit_wall(said) {
        Some(FinishedWall::UsageLimit)
    } else if standalone_auth_wall(said) {
        Some(FinishedWall::AuthRequired)
    } else {
        None
    }
}

/// Reports a worker's turn ending to its lead unless it finished quietly (woken later,
/// background work running, or no alphanumeric output) and asks nothing.
pub(in crate::server) fn report_to_lead(core: &Arc<Core>, agent_id: &str, ending: Ending) {
    let Some(lead) = core.names().reports_to(agent_id) else {
        return;
    };
    let stopped_by =
        (core.inbox().stopped_by(agent_id)).filter(|_| matches!(ending, Ending::Stopped { .. }));
    let chat_answer = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.feed.last_answer().map(TerminalAnswer::Said));
    let has_native_chat = chat_answer.is_some();
    let wrote_nothing = matches!((&ending, &chat_answer), (Ending::Finished, Some(None)));
    let comes_back = super::super::questions::sent_back_unwoken(core, agent_id)
        || core.agent_now(agent_id).in_background();
    let unwoken = matches!(ending, Ending::Finished)
        && super::super::questions::waits_unwoken(core, agent_id);
    let Some(runtime) = core.runtime() else {
        return;
    };
    core.harness().mailbox.report_begins(agent_id);
    let (core_arc, worker) = (core.clone(), agent_id.to_owned());
    runtime.spawn(async move {
        let core = core_arc;
        let _over = ReportOver(core.clone(), worker.clone());
        let answer = match chat_answer {
            Some(answer) => answer,
            None => {
                let turn = {
                    let (core, worker) = (core.clone(), worker.clone());
                    blocking(move || Ok(follow::terminal_answer(&core, &worker))).await
                };
                let Ok(turn) = turn else { return };
                let running = core.running_agents();
                let mut reported = core.harness().spawning.reported();
                reported.retain(|agent, _| *agent == worker || running.contains(agent));
                if matches!(ending, Ending::Finished) {
                    if let Some(start) = turn.start {
                        if reported.insert(worker.clone(), start) == Some(start) {
                            return;
                        }
                    }
                } else {
                    reported.remove(&worker);
                }
                drop(reported);
                turn.answer
            }
        };
        let in_group = messages::group::active_group_of(&core, &worker).is_some();
        let own_stop = stopped_by.as_ref() == Some(&lead);
        if own_stop {
            if in_group {
                messages::group::close_member_and_notify(&core, &worker);
            }
            elsewhere::send_commits(&core, &worker).await;
            return;
        }
        let has_ended_problem = ended_problem_summary(&core, &worker).is_some();
        if (wrote_nothing && !has_ended_problem)
            || quiet(&core, &worker, &ending, answer.as_ref(), comes_back)
        {
            elsewhere::send_commits(&core, &worker).await;
            let waiting_on_wake =
                comes_back || super::super::turn_state::set_a_wake(&core, &worker);
            if in_group && matches!(ending, Ending::Finished) && !waiting_on_wake {
                record_worker_done_for_chief(&core, &lead);
                let _ = messages::group::complete_member(
                    &core,
                    &worker,
                    "finished with no output".to_owned(),
                    None,
                )
                .await;
            }
            return;
        }
        let (settled, siblings_busy, artifacts) = {
            let (core, worker, lead) = (core.clone(), worker.clone(), lead.clone());
            blocking(move || {
                let settled = work_settled(&core, &worker);
                let busy = settled == Settled::ReadOnly
                    && !super::super::now::asks::person_waits_on(&core, &worker)
                    && messages::siblings_busy(&core, &worker, &lead);
                let artifacts = super::super::harness::pages::turn_artifacts(&core, &worker);
                Ok((settled, busy, artifacts))
            })
            .await
            .unwrap_or((Settled::Unsettled, false, Vec::new()))
        };
        let has_open_ask = core.harness().questions.has_open(&worker)
            || core.agent_vault().has_open_for(&worker)
            || core.bug_reports().has_open_for(&worker);
        if in_group {
            handle_grouped_ending(
                &core,
                worker,
                lead,
                ending,
                stopped_by,
                answer,
                &artifacts,
                has_open_ask,
                unwoken,
                has_native_chat,
            )
            .await;
            return;
        }
        let clean_done = matches!(ending, Ending::Finished)
            && !has_open_ask
            && !unwoken
            && !has_ended_problem
            && !matches!(
                answer.as_ref(),
                Some(TerminalAnswer::Said(said))
                    if finished_wall_failure(has_native_chat, said).is_some()
                        || super::super::questions::asks_in(said)
            );
        if clean_done {
            record_worker_done_for_chief(&core, &lead);
        }
        let calm = !has_open_ask
            && !has_ended_problem
            && is_calm(&ending, answer.as_ref(), settled, siblings_busy, unwoken);
        if let Some(line) = calm
            .then(|| calm_line(&core, &worker, answer.as_ref(), &artifacts))
            .flatten()
        {
            elsewhere::send_commits(&core, &worker).await;
            messages::report_calm(&core, worker, lead, line).await;
            return;
        }
        let stopped_by = stopped_by.map(|by| core.names().name_or_id(&by));
        let mut text = report(&core, &worker, ending, stopped_by, answer, &artifacts);
        if unwoken {
            text.push_str("\n\nIt says it waits, but nothing is set to wake it, and Sikemux already sent it back once to set a wake. Wake it with what it needs, take over what it waits on, or close it.");
        }
        elsewhere::send_commits(&core, &worker).await;
        messages::report(&core, worker, lead, text).await;
    });
}

/// Routes a grouped worker's turn ending through its active `GroupBarrier`.
///
/// Invariants:
/// 1. Clean `Ending::Finished` (no structured error in `inbox.ending().problem`, not unwoken,
///    and for unstructured PTY turns not a standalone provider wall) is held until all siblings
///    settle, regardless of markdown/prose words like `auth`, `failed`, or `REQUEST CHANGES`.
/// 2. Structured failures (`Ending::Failed`, `Ending::Gone`, `ended.problem`), crashes,
///    unexpected stops, or standalone PTY provider walls never silently wait: they mark the
///    member `Failed(reason)` and trigger `first_fail` flush or a `best_effort` immediate alert.
/// 3. Lead-targeted asks already delivered via `questions.rs` keep the member `Active` and the
///    barrier armed; person-targeted asks mark `AwaitingPersonAsk` without waking the lead early.
#[allow(clippy::too_many_arguments)]
async fn handle_grouped_ending(
    core: &Arc<Core>,
    worker: String,
    lead: String,
    ending: Ending,
    stopped_by: Option<String>,
    answer: Option<TerminalAnswer>,
    artifacts: &[super::super::harness::page_index::AgentArtifact],
    has_open_ask: bool,
    unwoken: bool,
    has_native_chat: bool,
) {
    if has_open_ask {
        elsewhere::send_commits(core, &worker).await;
        if core.harness().questions.has_open_for_lead(&worker) {
            return;
        }
        messages::group::note_person_ask_and_flush(
            core,
            &worker,
            "waiting on person ask".to_owned(),
        )
        .await;
        return;
    }

    if matches!(ending, Ending::Gone { asked: true, .. }) {
        elsewhere::send_commits(core, &worker).await;
        messages::group::close_member_and_notify(core, &worker);
        return;
    }

    let ended_problem = ended_problem_summary(core, &worker);
    let ended_problem_kind = ended_problem.as_ref().and_then(|(_, kind)| *kind);
    let ended_problem_said = ended_problem.map(|(reason, _)| reason);

    let clean_finished =
        matches!(ending, Ending::Finished) && !unwoken && ended_problem_said.is_none();
    if clean_finished {
        match answer.as_ref() {
            Some(TerminalAnswer::Said(said))
                if finished_wall_failure(has_native_chat, said).is_none() =>
            {
                if super::super::questions::asks_in(said) {
                    let stopped_by = stopped_by.map(|by| core.names().name_or_id(&by));
                    let text = report(core, &worker, ending, stopped_by, answer, artifacts);
                    elsewhere::send_commits(core, &worker).await;
                    messages::report(core, worker, lead, text).await;
                    return;
                }
                let clean_said =
                    super::super::harness::pages::sanitize_report_artifact_links(core, said);
                let ref_text = group_member_ref(core, &worker, artifacts);
                elsewhere::send_commits(core, &worker).await;
                record_worker_done_for_chief(core, &lead);
                let _ = messages::group::complete_member(core, &worker, clean_said, ref_text).await;
                return;
            }
            Some(TerminalAnswer::Screen(screen)) => {
                let ref_text = group_member_ref(core, &worker, artifacts);
                elsewhere::send_commits(core, &worker).await;
                record_worker_done_for_chief(core, &lead);
                let _ =
                    messages::group::complete_member(core, &worker, screen.clone(), ref_text).await;
                return;
            }
            None => {
                let ref_text = group_member_ref(core, &worker, artifacts);
                elsewhere::send_commits(core, &worker).await;
                record_worker_done_for_chief(core, &lead);
                let _ = messages::group::complete_member(
                    core,
                    &worker,
                    "finished with no output".to_owned(),
                    ref_text,
                )
                .await;
                return;
            }
            _ => {}
        }
    }

    let reason = grouped_failure_reason(
        &ending,
        answer.as_ref(),
        ended_problem_said.as_deref(),
        ended_problem_kind,
        unwoken,
        has_native_chat,
    );
    let stopped_by_name = stopped_by.map(|by| core.names().name_or_id(&by));
    let mut text = report(core, &worker, ending, stopped_by_name, answer, artifacts);
    if unwoken {
        text.push_str("\n\nIt says it waits, but nothing is set to wake it, and Sikemux already sent it back once to set a wake. Wake it with what it needs, take over what it waits on, or close it.");
    }
    elsewhere::send_commits(core, &worker).await;
    if !messages::group::fail_member(core, &worker, reason, Some(text.clone())).await {
        messages::report(core, worker, lead, text).await;
    }
}

fn grouped_failure_reason(
    ending: &Ending,
    answer: Option<&TerminalAnswer>,
    ended_problem: Option<&str>,
    ended_problem_kind: Option<FailureKind>,
    unwoken: bool,
    has_native_chat: bool,
) -> String {
    if unwoken {
        return "waiting without a wake".to_owned();
    }
    match ending {
        Ending::Failed(reason) => {
            let resolved = if reason == PAUSED_FOR_AGENTS {
                ended_problem.unwrap_or(reason)
            } else {
                reason.as_str()
            };
            if ended_problem_kind == Some(FailureKind::SignIn) && !sounds_auth_required(resolved) {
                format!("auth required: {}", crate::text::one_line(resolved))
            } else {
                resolved.to_owned()
            }
        }
        Ending::Gone { reason, .. } => reason
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or("exited unexpectedly")
            .to_owned(),
        Ending::Stopped { by_person: true } => "stopped by person".to_owned(),
        Ending::Stopped { by_person: false } => "turn cut off before finishing".to_owned(),
        Ending::Finished => {
            if let Some(problem) = ended_problem {
                return problem.to_owned();
            }
            if let Some(kind) = ended_problem_kind {
                return failure_kind_fallback(kind).to_owned();
            }
            match answer {
                Some(TerminalAnswer::Said(said)) => {
                    match finished_wall_failure(has_native_chat, said) {
                        Some(FinishedWall::UsageLimit) => {
                            format!("usage limit: {}", crate::text::one_line(said))
                        }
                        Some(FinishedWall::AuthRequired) => {
                            format!("auth required: {}", crate::text::one_line(said))
                        }
                        None => "failed".to_owned(),
                    }
                }
                _ => "failed".to_owned(),
            }
        }
    }
}

fn group_member_ref(
    core: &Core,
    worker: &str,
    artifacts: &[super::super::harness::page_index::AgentArtifact],
) -> Option<String> {
    if let Some(first) = artifacts.first() {
        return Some(format!("page {}", first.id));
    }
    if let Some(agent) = core.workspaces().agent(worker) {
        if let Some(tree) = &agent.worktree {
            return Some(format!("branch {}", tree.branch));
        }
    }
    Some("worker(read)".to_owned())
}

/// Releases the worker's pending-report guard on exit so close and calm-report rechecks can run.
struct ReportOver(Arc<Core>, String);

impl Drop for ReportOver {
    fn drop(&mut self) {
        self.0.harness().mailbox.report_over(&self.1);
        super::super::now::asks::turn_reported(&self.0, &self.1);
        super::super::messages::recheck_calm_for_child(&self.0, &self.1);
        super::super::finished::moved(&self.0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Settled {
    Unsettled,
    Landed,
    ReadOnly,
}

fn work_settled(core: &Arc<Core>, worker: &str) -> Settled {
    if super::super::turn_state::left_open(core, worker).is_some() {
        return Settled::Unsettled;
    }
    went_in(super::super::turn_state::work_now(core, worker))
}

pub(super) fn went_in(work: Option<sikemux_view::turn::WorkAt>) -> Settled {
    use sikemux_view::turn::WorkAt;
    match work {
        Some(WorkAt::Landed | WorkAt::Staged | WorkAt::Shipped) => Settled::Landed,
        Some(WorkAt::None) => Settled::ReadOnly,
        _ => Settled::Unsettled,
    }
}

fn reports_problem(said: &str) -> bool {
    let lower = said.to_lowercase();
    let padded = format!(" {} ", lower.replace([',', ';', ':', '.', '*', '\n'], " "));
    [
        " failed ",
        " failure ",
        " blocked ",
        " blocker ",
        " urgent ",
        " cannot proceed ",
        " can't proceed ",
        " could not ",
        " couldn't ",
    ]
    .iter()
    .any(|word| padded.contains(word))
}

pub(super) fn is_calm(
    ending: &Ending,
    answer: Option<&TerminalAnswer>,
    settled: Settled,
    siblings_busy: bool,
    unwoken: bool,
) -> bool {
    let Some(TerminalAnswer::Said(said)) = answer else {
        return false;
    };
    let clean = match settled {
        Settled::Unsettled => false,
        Settled::Landed => true,
        Settled::ReadOnly => siblings_busy && !reports_problem(said),
    };
    matches!(ending, Ending::Finished)
        && clean
        && !unwoken
        && !super::super::questions::asks_in(said)
        && !standalone_usage_limit_wall(said)
        && !standalone_auth_wall(said)
}

fn calm_line(
    core: &Core,
    worker: &str,
    answer: Option<&TerminalAnswer>,
    artifacts: &[super::super::harness::page_index::AgentArtifact],
) -> Option<String> {
    let Some(TerminalAnswer::Said(said)) = answer else {
        return None;
    };
    let clean_said = super::super::harness::pages::sanitize_report_artifact_links(core, said);
    let quote = crate::text::one_line(&clean_said).replace('"', "'");
    let quote = crate::text::clipped(&quote, CALM_QUOTE_CHARS);
    let mut line = match core
        .workspaces()
        .title(worker)
        .filter(|title| !title.is_empty())
    {
        Some(title) => format!(
            "finished its turn on \"{}\": \"{quote}\"",
            crate::text::one_line(&title).replace('"', "'")
        ),
        None => format!("finished its turn: \"{quote}\""),
    };
    if let Some(handoff) = super::super::harness::pages::format_calm_handoff(artifacts) {
        line.push_str(" · ");
        line.push_str(&handoff);
    }
    Some(line)
}

pub(crate) fn quiet(
    core: &Core,
    worker: &str,
    ending: &Ending,
    answer: Option<&TerminalAnswer>,
    comes_back: bool,
) -> bool {
    if !matches!(ending, Ending::Finished) {
        return false;
    }
    if ended_problem_summary(core, worker).is_some() {
        return false;
    }
    let has_native_chat = core.chats().get(worker).is_some();
    match answer {
        Some(TerminalAnswer::Said(said))
            if says_nothing(said) || sikemux_fold::update::is_compact_ack(said) =>
        {
            true
        }
        Some(TerminalAnswer::Said(said))
            if super::super::questions::asks_in(said)
                || finished_wall_failure(has_native_chat, said).is_some() =>
        {
            false
        }
        Some(TerminalAnswer::Said(said))
            if super::super::questions::waits_in(said) && core.triggers().has_wake(worker) =>
        {
            true
        }
        _ => comes_back || super::super::turn_state::set_a_wake(core, worker),
    }
}

fn says_nothing(answer: &str) -> bool {
    !answer.chars().any(char::is_alphanumeric)
}

pub(crate) fn terminal_turn_ended(core: &Core, agent_id: &str, ending: Ending) {
    if core.runtime().is_none() {
        return;
    }
    if let Some(core) = core.arc() {
        core.note_ending(agent_id, ending);
    }
}

fn report(
    core: &Core,
    worker: &str,
    ending: Ending,
    stopped_by: Option<String>,
    answer: Option<TerminalAnswer>,
    artifacts: &[super::super::harness::page_index::AgentArtifact],
) -> String {
    let has_native_chat = core.chats().get(worker).is_some();
    let ended_problem = ended_problem_summary(core, worker).map(|(reason, _)| reason);
    let finished_problem = match (&ending, &answer) {
        (Ending::Finished, _) if ended_problem.is_some() => ended_problem,
        (Ending::Finished, Some(TerminalAnswer::Said(said)))
            if finished_wall_failure(has_native_chat, said).is_some() =>
        {
            Some(said.clone())
        }
        _ => None,
    };
    let because = |reason: Option<&str>| match reason.filter(|reason| !reason.trim().is_empty()) {
        Some(reason) => format!(": {reason}"),
        None => ".".to_owned(),
    };
    let wrote = |answer: TerminalAnswer, heading: &str| match answer {
        TerminalAnswer::Said(said) => {
            let clean_said =
                super::super::harness::pages::sanitize_report_artifact_links(core, &said);
            format!("{heading}\n\n{}", cut(&clean_said))
        }
        TerminalAnswer::Screen(screen) => format!(
            "Sikemux cannot read its session, so this is the end of its screen:\n\n{}",
            cut(&screen)
        ),
    };
    let mut failure_reason: Option<String> = None;
    let is_failure;
    let (what, last) = match ending {
        Ending::Finished => match finished_problem {
            Some(said) => {
                is_failure = true;
                let trimmed = crate::text::one_line(&said);
                failure_reason = Some(trimmed.clone());
                (format!("Its turn failed: {}", cut(&trimmed)), None)
            }
            None => {
                is_failure = false;
                match answer {
                    Some(answer @ TerminalAnswer::Said(_)) => (wrote(answer, REPORT_OPENING), None),
                    Some(screen) => (format!("Finished its turn. {}", wrote(screen, "")), None),
                    None => (
                        "Finished its turn without writing an answer.".to_owned(),
                        None,
                    ),
                }
            }
        },
        Ending::Stopped { by_person: true } => {
            is_failure = false;
            (
                "The person stopped it before it finished its turn.".to_owned(),
                answer,
            )
        }
        Ending::Stopped { by_person: false } if stopped_by.is_some() => {
            is_failure = false;
            (
                format!(
                    "@{} stopped it before it finished its turn.",
                    stopped_by.unwrap_or_default()
                ),
                answer,
            )
        }
        Ending::Stopped { by_person: false } => {
            is_failure = true;
            (
                "Its turn was cut off before it finished. The person did not stop it: Sikemux restarted it, or its CLI ended the turn.".to_owned(),
                answer,
            )
        }
        Ending::Failed(reason) => {
            is_failure = true;
            let resolved = if reason == PAUSED_FOR_AGENTS {
                ended_problem_summary(core, worker)
                    .map(|(said, _)| said)
                    .unwrap_or(reason)
            } else {
                reason
            };
            failure_reason = Some(resolved.clone());
            (
                format!("Its turn failed{}", because(Some(resolved.as_str()))),
                answer,
            )
        }
        Ending::Gone {
            reason,
            mid_turn: true,
            asked,
        } => {
            is_failure = !asked;
            failure_reason = reason.clone();
            (
                format!(
                    "Stopped running before it finished its turn{}",
                    because(reason.as_deref())
                ),
                answer,
            )
        }
        Ending::Gone {
            reason,
            mid_turn: false,
            asked,
        } => {
            is_failure = !asked;
            failure_reason = reason.clone();
            (
                format!("Stopped running{}", because(reason.as_deref())),
                None,
            )
        }
    };
    let mut text = match last {
        Some(last) => format!("{what}\n\n{}", wrote(last, "What it wrote last:")),
        None => what,
    };
    if is_failure {
        if let Some(context) = failure_context(core, worker, failure_reason.as_deref()) {
            text.push_str(&format!("\n\n{context}"));
        }
    }
    if let Some(card) = super::super::board::card_line(core, worker) {
        text.push_str(&format!("\n\n{card}"));
    }
    if let Some(handoff) = super::super::harness::pages::format_handoff_block(artifacts) {
        text.push_str(&format!("\n\n{handoff}"));
    }
    text
}

/// Concise, non-PII operational context appended to worker failure/stop reports so the lead can
/// immediately decide whether to move accounts (`agent_account`), switch model/cli, respawn, or
/// wait — without bouncing a duplicate `ask` to the person on `accounts_by_hand` providers.
fn failure_context(core: &Core, worker: &str, reason: Option<&str>) -> Option<String> {
    let chat = core.chats().get(worker);
    let saved = core.workspaces().agent(worker);
    let launch = chat.as_ref().map(|chat| chat.current_launch());

    let cli = launch
        .as_ref()
        .map(|l| l.provider.clone())
        .or_else(|| saved.as_ref().map(|a| a.provider.clone()))?;

    let book = core.workspaces().accounts().unwrap_or_default();
    let account = launch
        .as_ref()
        .and_then(|l| l.account.as_ref())
        .and_then(|acct| safe_account_name(&acct.id, Some(&acct.label)))
        .or_else(|| {
            saved
                .as_ref()
                .and_then(|a| a.profile_id.as_deref())
                .and_then(|id| {
                    let label = book.profile(id).map(|p| p.name.as_str());
                    safe_account_name(id, label)
                })
        })
        .unwrap_or_else(|| "default".to_owned());

    let model = launch
        .as_ref()
        .and_then(|l| l.model.clone())
        .or_else(|| saved.as_ref().and_then(|a| a.model.clone()));

    let problem_kind = core
        .inbox()
        .ending(worker)
        .and_then(|ended| ended.problem)
        .and_then(|problem| problem.kind);
    let reason_text = reason.unwrap_or_default();
    let is_auth = problem_kind == Some(FailureKind::SignIn) || sounds_auth_required(reason_text);
    let is_limit = problem_kind == Some(FailureKind::Limit) || out_of_usage(reason_text);

    let failover = if is_auth {
        "unavailable (sign-in required)"
    } else if by_hand(&cli) || !book.auto_switches(&cli) {
        "disabled"
    } else {
        let current_id = launch
            .as_ref()
            .and_then(|l| l.account.as_ref().map(|a| a.id.as_str()))
            .or_else(|| saved.as_ref().and_then(|a| a.profile_id.as_deref()));
        let has_fallbacks = launch.as_ref().is_some_and(|l| !l.fallbacks.is_empty())
            || book
                .profiles
                .iter()
                .any(|p| p.provider == cli && Some(p.id.as_str()) != current_id);
        if !has_fallbacks {
            "unavailable (no fallback account)"
        } else if is_limit {
            "exhausted (no viable fallback account)"
        } else {
            "not triggered"
        }
    };

    let mut fields = vec![format!("cli={cli}"), format!("account={account}")];
    if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
        fields.push(format!("model={model}"));
    }
    fields.push(format!("auto-failover={failover}"));
    let action = if by_hand(&cli) && is_limit {
        let label = crate::agent_catalog::agent(&cli)
            .map(|kind| kind.label)
            .unwrap_or(cli.as_str());
        format!(
            "Only the person moves {label}'s running chats and Sikemux already handles manual move offers via its own card — do not raise an ask for account switching; decide model/cli fallback, respawn, or wait internally."
        )
    } else if by_hand(&cli) {
        let label = crate::agent_catalog::agent(&cli)
            .map(|kind| kind.label)
            .unwrap_or(cli.as_str());
        format!(
            "Only the person moves {label}'s running chats (do not raise an ask for account switching); switch model/cli, respawn, or wait internally."
        )
    } else {
        format!(
            "Move account with {}, switch model/cli, or respawn.",
            sikemux_base::cli::tool_hints::WORKER_ACCOUNT
        )
    };
    Some(format!("Context: {}. {action}", fields.join(", ")))
}

/// Returns a non-PII account identifier (never an email address).
fn safe_account_name(id: &str, label: Option<&str>) -> Option<String> {
    if let Some(label) = label
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains('@'))
    {
        return Some(label.to_owned());
    }
    let id = id.trim();
    if !id.is_empty() && !id.contains('@') {
        return Some(id.to_owned());
    }
    None
}

/// Keeps the head and tail within `MAX_REPORT_BYTES` because the tail carries remaining work.
fn cut(answer: &str) -> String {
    if answer.len() <= MAX_REPORT_BYTES {
        return answer.to_owned();
    }
    let half = MAX_REPORT_BYTES / 2;
    let mut end = half;
    while !answer.is_char_boundary(end) {
        end -= 1;
    }
    let mut start = answer.len() - half;
    while !answer.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "{}\n\n[{} KB in the middle left out; read it with {}.]\n\n{}",
        answer.get(..end).unwrap_or_default().trim_end(),
        (start - end).div_ceil(1024),
        sikemux_base::cli::tool_hints::WORKER_READ,
        answer.get(start..).unwrap_or_default().trim_start()
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;
    use sikemux_base::cli::protocol::HarnessRequest;
    use sikemux_chat::server::chat::{Fault, Origin as ChatOrigin};
    use sikemux_wire::protocol::{ChatAccount, ChatLaunch, PermissionMode};

    use super::*;
    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    #[tokio::test(flavor = "multi_thread")]
    async fn scheduled_trigger_and_busy_siblings_never_suppress_failure_or_auth_reports() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&repo).unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project = add_project(&core, AddProjectParams::at(repo))
            .await
            .unwrap();
        let folder = project.path.to_string_lossy().into_owned();

        let open =
            |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
        core.names().give(
            Starting {
                agent_id: "chief",
                project: folder.clone(),
                provider: Some("antigravity"),
                resume_id: None,
            },
            open(&["chief"]),
        );
        core.names()
            .hire(
                Worker {
                    agent_id: "haiba",
                    lead: "chief",
                    project: None,
                    provider: "antigravity",
                    session: Some("ses-haiba"),
                    reports: true,
                    task: None,
                },
                open(&["chief", "haiba"]),
            )
            .unwrap();
        core.names().settle(open(&["chief", "haiba"]));

        // Give @Haiba an active scheduled trigger ("1 scheduled" -> set_a_wake == true).
        let req = HarnessRequest {
            id: "1".into(),
            project: folder,
            agent_id: Some("haiba".into()),
            method: "trigger_add".into(),
            params: json!({
                "title": "Poll CI",
                "prompt": "Check CI run",
                "in": 3600,
            }),
        };
        crate::server::triggers::add(&core, &req)
            .await
            .expect("trigger added");
        assert!(crate::server::turn_state::set_a_wake(&core, "haiba"));

        // A calm finish with a scheduled trigger stays quiet.
        let ok_answer = TerminalAnswer::Said("Scheduled follow-up check.".into());
        assert!(quiet(
            &core,
            "haiba",
            &Ending::Finished,
            Some(&ok_answer),
            false
        ));

        // Auth-required stop, usage-limit failure, and finished turns carrying those errors
        // are NEVER suppressed by a scheduled trigger or deferred as calm when siblings work.
        let auth_gone = Ending::Gone {
            reason: Some("Authentication required".into()),
            mid_turn: false,
            asked: false,
        };
        assert!(!quiet(&core, "haiba", &auth_gone, None, false));
        assert!(!is_calm(&auth_gone, None, Settled::ReadOnly, true, false));

        let limit_failed = Ending::Failed("5-hour third-party usage limit reached".into());
        assert!(!quiet(&core, "haiba", &limit_failed, None, false));
        assert!(!is_calm(&limit_failed, None, Settled::Landed, true, false));

        let limit_said = TerminalAnswer::Said("5-hour third-party usage limit reached".into());
        assert!(!quiet(
            &core,
            "haiba",
            &Ending::Finished,
            Some(&limit_said),
            false
        ));
        assert!(!is_calm(
            &Ending::Finished,
            Some(&limit_said),
            Settled::ReadOnly,
            true,
            false
        ));

        let auth_said = TerminalAnswer::Said("Authentication required".into());
        assert!(!quiet(
            &core,
            "haiba",
            &Ending::Finished,
            Some(&auth_said),
            false
        ));
        assert!(!is_calm(
            &Ending::Finished,
            Some(&auth_said),
            Settled::ReadOnly,
            true,
            false
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failure_report_carries_actionable_non_pii_metadata_and_exact_limit_text() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&repo).unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project = add_project(&core, AddProjectParams::at(repo))
            .await
            .unwrap();

        let launch = ChatLaunch {
            agent_id: "haiba".into(),
            provider: "antigravity".into(),
            cwd: project.path.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: Some("claude-opus-5-5".into()),
            model_provider: None,
            effort: Some("high".into()),
            account: Some(ChatAccount {
                id: "acct-pro-2".into(),
                label: "person@example.com".into(),
                env: Default::default(),
            }),
            fallbacks: Vec::new(),
        };
        let running = core
            .chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .unwrap();

        // Recording a Limit turn failure preserves the exact limit text in inbox and never
        // replaces it with PAUSED_FOR_AGENTS.
        running.chat.turn_failing(
            &json!({
                "message": "5-hour third-party usage limit reached",
                "failure": { "kind": "limit" }
            }),
            Fault::Account,
        );
        let limit_text = report(
            &core,
            "haiba",
            Ending::Failed("5-hour third-party usage limit reached".into()),
            None,
            None,
            &[],
        );
        assert!(
            limit_text.contains("5-hour third-party usage limit reached"),
            "exact limit message must be preserved: {limit_text}"
        );
        assert!(
            !limit_text.contains(PAUSED_FOR_AGENTS),
            "limit report must not tell lead there is nothing to do: {limit_text}"
        );
        assert!(limit_text.contains("cli=antigravity"), "{limit_text}");
        assert!(limit_text.contains("account=acct-pro-2"), "{limit_text}");
        assert!(
            !limit_text.contains("person@example.com"),
            "email PII must never appear in reports: {limit_text}"
        );
        assert!(limit_text.contains("model=claude-opus-5-5"), "{limit_text}");
        assert!(
            limit_text.contains("auto-failover=disabled"),
            "{limit_text}"
        );
        assert!(
            !limit_text.contains("Move account with agent_account"),
            "by_hand limit report must not invite agent_account: {limit_text}"
        );
        assert!(
            limit_text.contains("Sikemux already handles manual move offers via its own card")
                && limit_text.contains("do not raise an ask for account switching")
                && limit_text.contains("decide model/cli fallback, respawn, or wait internally"),
            "by_hand limit report must prevent duplicate account-switch asks: {limit_text}"
        );

        // Auth-required unexpected stop also carries actionable metadata.
        let auth_text = report(
            &core,
            "haiba",
            Ending::Gone {
                reason: Some("Authentication required".into()),
                mid_turn: false,
                asked: false,
            },
            None,
            None,
            &[],
        );
        assert!(
            auth_text.contains("Stopped running: Authentication required"),
            "{auth_text}"
        );
        assert!(
            auth_text.contains("auto-failover=unavailable (sign-in required)"),
            "{auth_text}"
        );
        assert!(auth_text.contains("cli=antigravity"), "{auth_text}");
        assert!(auth_text.contains("model=claude-opus-5-5"), "{auth_text}");
        assert!(
            auth_text.contains("do not raise an ask for account switching")
                && !auth_text.contains("Move account with agent_account"),
            "{auth_text}"
        );

        // Non-by_hand providers still suggest agent_account for moving accounts.
        let claude_launch = ChatLaunch {
            agent_id: "claude-worker".into(),
            provider: "claude".into(),
            cwd: project.path.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: Some("claude-opus-4-6".into()),
            model_provider: None,
            effort: None,
            account: Some(ChatAccount {
                id: "acct-claude-1".into(),
                label: "work-claude".into(),
                env: Default::default(),
            }),
            fallbacks: Vec::new(),
        };
        core.chats()
            .insert(&core, claude_launch, ChatOrigin::default(), None)
            .unwrap();
        let claude_limit = report(
            &core,
            "claude-worker",
            Ending::Failed("usage limit reached".into()),
            None,
            None,
            &[],
        );
        assert!(
            claude_limit.contains(&format!(
                "Move account with {}, switch model/cli, or respawn.",
                sikemux_base::cli::tool_hints::WORKER_ACCOUNT
            )),
            "non-by_hand limit report should still suggest worker account: {claude_limit}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn autocompact_after_substantive_report_delivers_report_and_suppresses_compact_ack() {
        use crate::server::names::{Starting, Worker};
        use sikemux_chat::server::chat::ChatCommand;
        use sikemux_fold::ChatEventKind;
        use sikemux_wire::protocol::ChatStart;
        use std::collections::HashSet;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&repo).unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project = add_project(&core, AddProjectParams::at(repo))
            .await
            .unwrap();
        let folder = project.path.to_string_lossy().into_owned();
        let open =
            |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
        let all_ids = ["chief", "amaryllis", "compact-only"];

        core.names().give(
            Starting {
                agent_id: "chief",
                project: folder.clone(),
                provider: Some("antigravity"),
                resume_id: None,
            },
            open(&["chief"]),
        );
        for worker in ["amaryllis", "compact-only"] {
            core.names()
                .hire(
                    Worker {
                        agent_id: worker,
                        lead: "chief",
                        project: None,
                        provider: "antigravity",
                        session: Some(&format!("ses-{worker}")),
                        reports: true,
                        task: None,
                    },
                    open(&all_ids),
                )
                .unwrap();
        }
        core.names().settle(open(&all_ids));

        let make_launch = |id: &str| ChatLaunch {
            agent_id: id.into(),
            provider: "antigravity".into(),
            cwd: project.path.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let mut chief_running = core
            .chats()
            .insert(&core, make_launch("chief"), ChatOrigin::default(), None)
            .unwrap();
        chief_running.chat.mark_ready(ChatStart {
            session_id: "ses-chief".into(),
            capabilities: json!({ "steering": true }),
            setup: json!({}),
        });
        let worker_running = core
            .chats()
            .insert(&core, make_launch("amaryllis"), ChatOrigin::default(), None)
            .unwrap();
        let compact_only_running = core
            .chats()
            .insert(
                &core,
                make_launch("compact-only"),
                ChatOrigin::default(),
                None,
            )
            .unwrap();

        let report_body = (0..75)
            .map(|i| {
                format!(
                    "## Section {i:02}\nAudit finding {i:02}: {}",
                    "detail ".repeat(48).trim_end()
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        assert!(report_body.len() > 24 * 1024);

        // Turn 1: worker emits a 26 KB audit report, then auto-compaction runs and replies with
        // Antigravity's canned compaction ack.
        worker_running
            .chat
            .feed
            .emit(ChatEventKind::Prompt, json!({ "text": "Audit repository" }));
        worker_running
            .chat
            .feed
            .emit(ChatEventKind::TurnStarted, json!({}));
        worker_running.chat.feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": report_body }
                }
            }),
        );
        worker_running.chat.feed.emit(
            ChatEventKind::TurnCompleted,
            json!({ "stopReason": "end_turn" }),
        );
        worker_running.chat.feed.emit(
            ChatEventKind::Prompt,
            json!({ "text": "/compact Sikemux keeps the record of this chat." }),
        );
        worker_running
            .chat
            .feed
            .emit(ChatEventKind::TurnStarted, json!({}));
        worker_running.chat.feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Context compacted. Ready for the next instruction." }
                }
            }),
        );
        worker_running.chat.feed.emit(
            ChatEventKind::TurnCompleted,
            json!({ "stopReason": "end_turn" }),
        );

        report_to_lead(&core, "amaryllis", Ending::Finished);

        let delivered = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while let Some(cmd) = chief_running.queue.recv().await {
                if let ChatCommand::Letter { text, reply, .. } = cmd {
                    let _ = reply.send(sikemux_chat::server::chat::Delivery::NewTurn);
                    return text;
                }
            }
            panic!("chief command queue closed before report arrived");
        })
        .await
        .expect("parent receives substantive report");

        assert!(
            delivered.contains("## Section 00"),
            "parent must receive worker's audit report: {delivered}"
        );
        assert!(
            !delivered.contains("Context compacted. Ready for the next instruction."),
            "parent must never receive canned compaction ack: {delivered}"
        );

        // A worker whose turn only produced a compaction ack must emit NO completion report.
        compact_only_running.chat.feed.emit(
            ChatEventKind::Prompt,
            json!({ "text": "/compact Sikemux keeps the record of this chat." }),
        );
        compact_only_running
            .chat
            .feed
            .emit(ChatEventKind::TurnStarted, json!({}));
        compact_only_running.chat.feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Context compacted. Ready for the next instruction." }
                }
            }),
        );
        compact_only_running.chat.feed.emit(
            ChatEventKind::TurnCompleted,
            json!({ "stopReason": "end_turn" }),
        );

        report_to_lead(&core, "compact-only", Ending::Finished);

        let spurious = tokio::time::timeout(std::time::Duration::from_millis(250), async {
            while let Some(cmd) = chief_running.queue.recv().await {
                if let ChatCommand::Letter { text, reply, .. } = cmd {
                    let _ = reply.send(sikemux_chat::server::chat::Delivery::NewTurn);
                    return text;
                }
            }
            panic!("chief command queue closed");
        })
        .await;
        assert!(
            spurious.is_err(),
            "compaction-only turn must never emit a completion report: {spurious:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn completed_antigravity_report_with_auth_token_fail_prose_is_never_classified_as_failed()
    {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&repo).unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project = add_project(&core, AddProjectParams::at(repo))
            .await
            .unwrap();

        let launch = ChatLaunch {
            agent_id: "ohgi".into(),
            provider: "antigravity".into(),
            cwd: project.path.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: Some("gemini-4-neon".into()),
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let running = core
            .chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .unwrap();

        let review = "### Reviewer 1 Report: OAuth & Token Audit\n\n\
            - Auth required check on `/api/org`: PASS (returns 401 SignInRequired).\n\
            - Unauthenticated token replay test: FAIL.\n\
            - Usage limit reached error copy: verified.\n\n\
            ### Verdict: REQUEST CHANGES";
        let finished_report = report(
            &core,
            "ohgi",
            Ending::Finished,
            None,
            Some(TerminalAnswer::Said(review.to_owned())),
            &[],
        );
        assert!(
            finished_report.starts_with(REPORT_OPENING),
            "completed review must use normal report opening, not failure: {finished_report}"
        );
        assert!(
            !finished_report.contains("Its turn failed")
                && !finished_report.contains("auto-failover=unavailable (sign-in required)"),
            "completed review must never be classified as auth-required failure: {finished_report}"
        );

        // A real structured 401 / SignInRequired failure on the same worker still reports as
        // an auth-required failure.
        running.chat.turn_failing(
            &json!({
                "message": "Error 401: SignInRequired",
                "failure": { "kind": "signIn" }
            }),
            Fault::Account,
        );
        let auth_failure_report = report(
            &core,
            "ohgi",
            Ending::Failed("Error 401: SignInRequired".into()),
            None,
            None,
            &[],
        );
        assert!(
            auth_failure_report.contains("Its turn failed: Error 401: SignInRequired"),
            "{auth_failure_report}"
        );
        assert!(
            auth_failure_report.contains("auto-failover=unavailable (sign-in required)"),
            "{auth_failure_report}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ended_problem_with_empty_said_is_consistent_across_report_group_and_calm() {
        use crate::server::names::{Starting, Worker};
        use sikemux_chat::server::chat::ChatCommand;
        use sikemux_fold::ChatEventKind;
        use sikemux_wire::protocol::ChatStart;
        use std::collections::HashSet;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("shop");
        std::fs::create_dir_all(&repo).unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project = add_project(&core, AddProjectParams::at(repo))
            .await
            .unwrap();
        let folder = project.path.to_string_lossy().into_owned();
        let open =
            |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
        let all_ids = ["chief", "worker", "sibling"];

        core.names().give(
            Starting {
                agent_id: "chief",
                project: folder,
                provider: Some("antigravity"),
                resume_id: None,
            },
            open(&["chief"]),
        );
        for id in ["worker", "sibling"] {
            core.names()
                .hire(
                    Worker {
                        agent_id: id,
                        lead: "chief",
                        project: None,
                        provider: "antigravity",
                        session: Some(&format!("ses-{id}")),
                        reports: true,
                        task: None,
                    },
                    open(&all_ids),
                )
                .unwrap();
        }
        core.names().settle(open(&all_ids));

        let make_launch = |id: &str| ChatLaunch {
            agent_id: id.into(),
            provider: "antigravity".into(),
            cwd: project.path.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: Some("gemini-4-neon".into()),
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let mut chief_running = core
            .chats()
            .insert(&core, make_launch("chief"), ChatOrigin::default(), None)
            .unwrap();
        chief_running.chat.mark_ready(ChatStart {
            session_id: "ses-chief".into(),
            capabilities: json!({ "steering": true }),
            setup: json!({}),
        });
        let worker_running = core
            .chats()
            .insert(&core, make_launch("worker"), ChatOrigin::default(), None)
            .unwrap();
        let sibling_running = core
            .chats()
            .insert(&core, make_launch("sibling"), ChatOrigin::default(), None)
            .unwrap();

        // Keep sibling mid-turn so a normal ReadOnly worker would qualify for `is_calm`.
        sibling_running
            .chat
            .feed
            .emit(ChatEventKind::TurnStarted, json!({}));

        // Worker emits a normal-looking line, then records an empty-`said` structured SignIn
        // problem before `Ending::Finished`.
        worker_running
            .chat
            .feed
            .emit(ChatEventKind::Prompt, json!({ "text": "Check repo" }));
        worker_running
            .chat
            .feed
            .emit(ChatEventKind::TurnStarted, json!({}));
        worker_running.chat.feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Done checking." }
                }
            }),
        );
        worker_running.chat.turn_failing(
            &json!({ "message": "", "failure": { "kind": "signIn" } }),
            Fault::Account,
        );

        let answer = TerminalAnswer::Said("Done checking.".to_owned());
        assert!(
            is_calm(
                &Ending::Finished,
                Some(&answer),
                Settled::ReadOnly,
                true,
                false
            ),
            "baseline answer without ended.problem would be calm"
        );
        assert!(
            !quiet(&core, "worker", &Ending::Finished, Some(&answer), false),
            "empty-said structured problem must not be quiet"
        );
        let (summary, kind) = ended_problem_summary(&core, "worker").expect("problem summary");
        assert_eq!(summary, "auth required");
        assert_eq!(kind, Some(FailureKind::SignIn));
        assert_eq!(
            grouped_failure_reason(
                &Ending::Finished,
                Some(&answer),
                Some(&summary),
                kind,
                false,
                true,
            ),
            "auth required"
        );
        let direct_report = report(
            &core,
            "worker",
            Ending::Finished,
            None,
            Some(TerminalAnswer::Said("Done checking.".to_owned())),
            &[],
        );
        assert!(
            direct_report.contains("Its turn failed: auth required"),
            "report() must match handle_grouped_ending on empty-said SignIn problem: {direct_report}"
        );
        assert!(
            direct_report.contains("auto-failover=unavailable (sign-in required)"),
            "{direct_report}"
        );

        // End-to-end: `report_to_lead` must deliver the failure report immediately instead of
        // parking it as a calm note while sibling is busy.
        report_to_lead(&core, "worker", Ending::Finished);
        let delivered = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while let Some(cmd) = chief_running.queue.recv().await {
                if let ChatCommand::Letter { text, reply, .. } = cmd {
                    let _ = reply.send(sikemux_chat::server::chat::Delivery::NewTurn);
                    return text;
                }
            }
            panic!("chief command queue closed before failure report arrived");
        })
        .await
        .expect("lead receives failure report rather than calm deferral");
        assert!(
            delivered.contains("Its turn failed: auth required"),
            "non-grouped worker with ended.problem must not slip into report_calm: {delivered}"
        );

        // Empty-said structured Limit problem agrees across report() and grouped_failure_reason().
        worker_running.chat.turn_failing(
            &json!({ "message": "", "failure": { "kind": "limit" } }),
            Fault::Account,
        );
        let (limit_summary, limit_kind) =
            ended_problem_summary(&core, "worker").expect("limit summary");
        assert_eq!(limit_summary, "usage limit reached");
        assert_eq!(limit_kind, Some(FailureKind::Limit));
        assert_eq!(
            grouped_failure_reason(
                &Ending::Finished,
                Some(&answer),
                Some(&limit_summary),
                limit_kind,
                false,
                true,
            ),
            "usage limit reached"
        );
        let limit_report = report(&core, "worker", Ending::Finished, None, Some(answer), &[]);
        assert!(
            limit_report.contains("Its turn failed: usage limit reached"),
            "{limit_report}"
        );
    }
}
