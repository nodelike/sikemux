use std::sync::Arc;

use sikemux_fold::REPORT_OPENING;

use super::super::connection::blocking;
use super::super::follow::{self, TerminalAnswer};
use super::super::hosts::spawn as elsewhere;
use super::super::messages;
use super::super::Core;
use super::Ending;
use crate::acp::failure::{out_of_usage, PAUSED_FOR_AGENTS};
use crate::server::activity::ActivityCore;
use crate::server::agent_now::AgentNowCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};

const MAX_REPORT_BYTES: usize = 6 * 1024;
const CALM_QUOTE_CHARS: usize = 200;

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
    let wrote_nothing = matches!((&ending, &chat_answer), (Ending::Finished, Some(None)));
    let comes_back = super::super::questions::sent_back_unwoken(core, agent_id)
        || core.agent_now(agent_id).in_background();
    let unwoken = super::super::questions::waits_unwoken(core, agent_id);
    core.harness().mailbox.report_begins(agent_id);
    let (core, worker) = (core.clone(), agent_id.to_owned());
    tokio::spawn(async move {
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
        let own_stop = stopped_by.as_ref() == Some(&lead);
        if wrote_nothing || own_stop || quiet(&core, &worker, &ending, answer.as_ref(), comes_back)
        {
            elsewhere::send_commits(&core, &worker).await;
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
        let calm =
            !has_open_ask && is_calm(&ending, answer.as_ref(), settled, siblings_busy, unwoken);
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
        && !out_of_usage(said)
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

fn quiet(
    core: &Core,
    worker: &str,
    ending: &Ending,
    answer: Option<&TerminalAnswer>,
    comes_back: bool,
) -> bool {
    if !matches!(ending, Ending::Finished) {
        return false;
    }
    match answer {
        Some(TerminalAnswer::Said(said)) if says_nothing(said) => true,
        Some(TerminalAnswer::Said(said))
            if super::super::questions::asks_in(said) || out_of_usage(said) =>
        {
            false
        }
        _ => comes_back || super::super::turn_state::set_a_wake(core, worker),
    }
}

fn says_nothing(answer: &str) -> bool {
    !answer.chars().any(char::is_alphanumeric)
}

pub(crate) fn terminal_turn_ended(core: &Core, agent_id: &str, ending: Ending) {
    if tokio::runtime::Handle::try_current().is_err() {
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
    let at_limit = |answer: &Option<TerminalAnswer>| matches!(answer, Some(TerminalAnswer::Said(said)) if out_of_usage(said));
    let paused = match &ending {
        Ending::Failed(reason) => reason == PAUSED_FOR_AGENTS || at_limit(&answer),
        Ending::Finished => at_limit(&answer),
        _ => false,
    };
    let answer = answer.filter(|_| !paused);
    let because = |reason: Option<String>| match reason.filter(|reason| !reason.trim().is_empty()) {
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
    let (what, last) = match ending {
        _ if paused => (PAUSED_FOR_AGENTS.to_owned(), None),
        Ending::Finished => match answer {
            Some(answer @ TerminalAnswer::Said(_)) => (wrote(answer, REPORT_OPENING), None),
            Some(screen) => (format!("Finished its turn. {}", wrote(screen, "")), None),
            None => (
                "Finished its turn without writing an answer.".to_owned(),
                None,
            ),
        },
        Ending::Stopped { by_person: true } => (
            "The person stopped it before it finished its turn.".to_owned(),
            answer,
        ),
        Ending::Stopped { by_person: false } if stopped_by.is_some() => (
            format!(
                "@{} stopped it before it finished its turn.",
                stopped_by.unwrap_or_default()
            ),
            answer,
        ),
        Ending::Stopped { by_person: false } => (
            "Its turn was cut off before it finished. The person did not stop it: Sikemux restarted it, or its CLI ended the turn.".to_owned(),
            answer,
        ),
        Ending::Failed(reason) => (format!("Its turn failed{}", because(Some(reason))), answer),
        Ending::Gone {
            reason,
            mid_turn: true,
            ..
        } => (
            format!(
                "Stopped running before it finished its turn{}",
                because(reason)
            ),
            answer,
        ),
        Ending::Gone {
            reason,
            mid_turn: false,
            ..
        } => (format!("Stopped running{}", because(reason)), None),
    };
    let mut text = match last {
        Some(last) => format!("{what}\n\n{}", wrote(last, "What it wrote last:")),
        None => what,
    };
    if let Some(card) = super::super::board::card_line(core, worker) {
        text.push_str(&format!("\n\n{card}"));
    }
    if let Some(handoff) = super::super::harness::pages::format_handoff_block(artifacts) {
        text.push_str(&format!("\n\n{handoff}"));
    }
    text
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
        "{}\n\n[{} KB in the middle left out; read it with agent_read.]\n\n{}",
        answer.get(..end).unwrap_or_default().trim_end(),
        (start - end).div_ceil(1024),
        answer.get(start..).unwrap_or_default().trim_start()
    )
}
