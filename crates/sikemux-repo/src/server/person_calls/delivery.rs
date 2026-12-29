use std::sync::Arc;
use std::time::Duration;

use sikemux_calls::questions::{AnswerParams, ALREADY_ANSWERED};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{
    AnswerCallParams, CallAnswer, CallClient, CallResult, CallUpdateState, PersonCall,
};
use sikemux_wire::protocol::{AgentStatus, ErrorKind};

use super::{
    attached, client_of, gone, kept, key_of, open, AfterStart, Source, ACCOUNT_REFUSED, GONE,
    NOT_A_CLIENT, ORG_PROJECT_REQUEST, ORG_WAITING, TEAMMATE_TRUST, TEAMMATE_WORK_REQUEST,
};
use crate::server::access::Peer;
use crate::server::desktop_holds::{self, DesktopHolds};
use crate::server::repo_state::RepoParts;
use crate::server::{Core, CoreError, CoreResult};

/// The option of a held action that lets it run once.
pub const HOLD_ALLOW: &str = "allow";
pub const HOLD_REFUSE: &str = "refuse";

/// What the person's answer is, as the call keeps it, and what they typed with it. A secret is
/// never kept.
fn answer_of(
    call: &PersonCall,
    client: CallClient,
    params: &AnswerCallParams,
) -> CoreResult<(CallAnswer, Option<String>)> {
    let text = |text: &Option<String>| {
        text.as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let (note, words) = (text(&params.note), text(&params.words));
    let known = |id: &String| call.options.iter().any(|option| option.id == *id);
    if params.option.as_ref().is_some_and(|id| !known(id)) {
        return Err("that is not one of the call's options".into());
    }
    let picked = params.option.is_some();
    if picked && words.is_some() {
        return Err("answer with an option and a note, or in your own words".into());
    }
    if !picked && words.is_none() {
        return Err("pick an option or answer in your own words".into());
    }
    let edited_fields = params
        .edited_fields
        .as_ref()
        .map(sikemux_view::calls::ApprovalEdits::edited_field_names)
        .unwrap_or_default();
    let typed = note.clone().or(words.clone());
    let answer = CallAnswer {
        option: params.option.clone(),
        options: Vec::new(),
        note,
        words,
        edited_fields,
        by: client,
        at: epoch_ms(),
        waited_ms: epoch_ms().saturating_sub(call.raised_at),
    };
    Ok((answer, typed))
}

pub(super) fn call_of(core: &Core, id: &str) -> CoreResult<PersonCall> {
    Ok(open(&core.person_calls().book.locked(), id)?.call.clone())
}

/// The person answers a call from the app, the notch or a phone.
pub async fn answer(core: &Arc<Core>, peer: &Peer, params: AnswerCallParams) -> CoreResult<()> {
    answer_inner(core, peer, params, false).await
}

/// Answers a call and awaits full downstream delivery before returning (used by batch approvals).
pub async fn answer_and_await(
    core: &Arc<Core>,
    peer: &Peer,
    params: AnswerCallParams,
) -> CoreResult<()> {
    answer_inner(core, peer, params, true).await
}

async fn answer_inner(
    core: &Arc<Core>,
    peer: &Peer,
    params: AnswerCallParams,
    await_delivery: bool,
) -> CoreResult<()> {
    let client = client_of(peer).ok_or(NOT_A_CLIENT)?;
    let call = call_of(core, &params.id)?;
    let (answer, typed) = answer_of(&call, client, &params)?;
    let waited_ms = answer.waited_ms;
    let had_choices = !call.options.is_empty();
    let picked_first = if had_choices {
        let first_label = call.options.first().map(|o| o.label.as_str());
        let picked = answer
            .option
            .as_deref()
            .or_else(|| answer.options.first().map(String::as_str));
        Some(picked.is_some() && picked == first_label)
    } else {
        None
    };
    let evidence_expanded = params.evidence_expanded;
    let edited_fields = params.edited_fields;
    crate::server::chat::prompt::check_attachments(&params.paths)?;
    if core.person_calls().all_questions_closed(core, &call.id) {
        core.person_calls().settle(&call.id, CallResult::Withdrawn);
        let work_id = call
            .work_id
            .as_deref()
            .and_then(|raw| raw.trim().trim_start_matches('#').parse::<u64>().ok());
        let harness = (!call.asker.cli.trim().is_empty()).then_some(call.asker.cli.as_str());
        (core.repo_above().ask_settled)(
            core,
            &call.id,
            work_id,
            harness,
            epoch_ms().saturating_sub(call.raised_at),
            true,
            None,
            !call.options.is_empty(),
            None,
            &call.asker.agent_id,
        );
        core.person_calls().changed_now(core);
        return Err(CoreError::of(ErrorKind::NotPending, ALREADY_ANSWERED));
    }
    let updating_agent = call
        .updating
        .as_ref()
        .filter(|updating| updating.state == CallUpdateState::Updating)
        .map(|updating| updating.agent.agent_id.clone())
        .filter(|agent_id| {
            !agent_id.is_empty()
                && *agent_id != call.asker.agent_id
                && !call
                    .joined
                    .iter()
                    .any(|joined| joined.agent_id == *agent_id)
        });
    let (call, source) = core.person_calls().take_answer(&call.id, answer)?;
    if let Err(error) = core.person_calls().starting_on_yes(&call.id) {
        return Err(core.person_calls().unanswer(core, &call.id, error));
    }
    if let Some(updater_id) = updating_agent {
        let core_stop = core.clone();
        let ask_name = call.name().to_owned();
        sikemux_base::runtime::spawn_task(async move {
            let note = format!("The person already answered \"{ask_name}\". Stop updating it.");
            let _ =
                (core_stop.repo_above().messages_from_sikemux)(&core_stop, updater_id, note).await;
        });
    }
    let work_id = call
        .work_id
        .as_deref()
        .and_then(|raw| raw.trim().trim_start_matches('#').parse::<u64>().ok());
    let harness = (!call.asker.cli.trim().is_empty()).then_some(call.asker.cli.as_str());
    (core.repo_above().ask_settled)(
        core,
        &call.id,
        work_id,
        harness,
        waited_ms,
        false,
        picked_first,
        had_choices,
        evidence_expanded,
        &call.asker.agent_id,
    );
    if params.from_push {
        core.person_calls().note_push_action_tapped();
    }
    core.person_calls().changed_now(core);
    let core = core.clone();
    let deliver_call = async move {
        let reached = Box::pin(deliver(
            &core,
            &call,
            &source,
            typed,
            params.paths,
            edited_fields,
        ))
        .await;
        if let Err(ref error) = reached {
            core.person_calls().reopen(&call.id);
            if error.kind == Some(ErrorKind::NotPending) {
                core.person_calls().settle(&call.id, CallResult::Withdrawn);
                let harness =
                    (!call.asker.cli.trim().is_empty()).then_some(call.asker.cli.as_str());
                let work_id = call
                    .work_id
                    .as_deref()
                    .and_then(|raw| raw.trim().trim_start_matches('#').parse::<u64>().ok());
                (core.repo_above().ask_settled)(
                    &core,
                    &call.id,
                    work_id,
                    harness,
                    epoch_ms().saturating_sub(call.raised_at),
                    true,
                    None,
                    !call.options.is_empty(),
                    None,
                    &call.asker.agent_id,
                );
            }
            core.person_calls().changed_now(&core);
        } else {
            core.person_calls().changed(&core);
        }
        reached
    };
    if await_delivery {
        return deliver_call.await;
    }
    let mut delivering = sikemux_base::runtime::spawn_task_value(deliver_call);
    match tokio::time::timeout(REPLY_WAITS_FOR_DELIVERY, &mut delivering).await {
        Ok(reached) => reached.unwrap_or(Ok(())),
        Err(_) => {
            sikemux_base::runtime::spawn_task(async move {
                if let Ok(Err(error)) = delivering.await {
                    eprintln!(
                        "sikemux core: an answered call did not reach its asker, so it is open again: {error}"
                    );
                }
            });
            Ok(())
        }
    }
}

/// How long answering a call waits for the answer to reach the asker, so an immediate failure
/// still reports in the reply without blocking the UI on slow agent wakes or remote relays.
const REPLY_WAITS_FOR_DELIVERY: Duration = Duration::from_millis(50);

/// Takes the answer to whatever raised the call.
pub(super) async fn deliver(
    core: &Arc<Core>,
    call: &PersonCall,
    source: &Source,
    typed: Option<String>,
    paths: Vec<String>,
    edited_fields: Option<sikemux_view::calls::ApprovalEdits>,
) -> CoreResult<()> {
    let answer = call.answer.as_ref().ok_or(GONE)?;
    let listed = || match (&typed, paths.is_empty()) {
        (_, true) => typed.clone(),
        (Some(typed), false) => Some(format!("{typed}\n\n{}", attached(&paths))),
        (None, false) => Some(attached(&paths)),
    };
    match source {
        Source::Question(_) => {
            let index = |option: &String| call.options.iter().position(|known| known.id == *option);
            let ids = core.person_calls().questions_of(&call.id);
            if ids.is_empty() {
                return Err(gone());
            }
            let answered_by = match &answer.by {
                CallClient::Teammate { name, .. } => Some(name.clone()),
                _ => None,
            };
            let mut failed = None;
            let mut delivered = Vec::new();
            let mut already_answered = Vec::new();
            for id in ids {
                if !(core.repo_above().questions_is_open)(core, &id) {
                    already_answered.push(id);
                    continue;
                }
                let params = AnswerParams {
                    id: id.clone(),
                    answer: typed.clone(),
                    paths: paths.clone(),
                    choice: answer.option.as_ref().and_then(index),
                    answered_by: answered_by.clone(),
                    edited_fields: edited_fields.clone().map(Box::new),
                    ..AnswerParams::default()
                };
                match (core.repo_above().questions_answer)(core, params).await {
                    Ok(()) => delivered.push(id),
                    Err(error) if error == ALREADY_ANSWERED => already_answered.push(id),
                    Err(error) => failed = failed.or(Some(error)),
                }
            }
            if let Some(error) = failed {
                for id in delivered.into_iter().chain(already_answered) {
                    core.person_calls()
                        .leave_source(&call.id, Source::Question(id));
                }
                return Err(error.into());
            }
            if delivered.is_empty() {
                return Err(CoreError::of(ErrorKind::NotPending, ALREADY_ANSWERED));
            }
            core.person_calls().settle(&call.id, CallResult::Heard);
        }
        Source::Forwarded {
            org,
            host,
            forward_id,
            ..
        } => {
            let action = sikemux_accounts::peer::ForwardedAskAction::Answer {
                option: answer.option.clone(),
                options: answer.options.clone(),
                note: answer.note.clone(),
                words: answer.words.clone().or(typed),
            };
            (core.repo_above().peer_reply_forwarded_ask)(
                core,
                org.clone(),
                host.clone(),
                forward_id.clone(),
                action,
            )
            .await
            .map_err(crate::server::CoreError::from)?;
            core.person_calls().settle(&call.id, CallResult::Heard);
        }
        Source::Raised
            if key_of(core, &call.id).is_some_and(|key| key.starts_with(ACCOUNT_REFUSED)) =>
        {
            let key = key_of(core, &call.id).unwrap_or_default();
            (core.repo_above().accounts_call_answered)(core, call, &key).await;
        }
        Source::Raised
            if key_of(core, &call.id).is_some_and(|key| key.starts_with(ORG_WAITING)) =>
        {
            let key = key_of(core, &call.id).unwrap_or_default();
            (core.repo_above().memory_call_answered)(core, call, &key);
        }
        Source::Raised
            if key_of(core, &call.id).is_some_and(|key| key.starts_with(TEAMMATE_TRUST)) =>
        {
            let key = key_of(core, &call.id).unwrap_or_default();
            (core.repo_above().teammate_trust_call_answered)(core, call, &key);
        }
        Source::Raised
            if key_of(core, &call.id).is_some_and(|key| key.starts_with(TEAMMATE_WORK_REQUEST)) =>
        {
            let key = key_of(core, &call.id).unwrap_or_default();
            (core.repo_above().teammate_work_request_answered)(core, call, &key, typed).await;
            core.person_calls().settle(&call.id, CallResult::Heard);
        }
        Source::Raised
            if key_of(core, &call.id).is_some_and(|key| key.starts_with(ORG_PROJECT_REQUEST)) =>
        {
            let key = key_of(core, &call.id).unwrap_or_default();
            (core.repo_above().org_project_request_call_answered)(core, call, &key, typed).await?;
            core.person_calls().settle(&call.id, CallResult::Heard);
        }
        Source::Raised if key_of(core, &call.id).is_some_and(|key| DesktopHolds::is_key(&key)) => {
            let key = key_of(core, &call.id).unwrap_or_default();
            desktop_holds::answered(core, call, &key, listed()).await;
        }
        Source::Raised => {
            tell_askers(core, call, listed()).await;
            core.person_calls().settle(&call.id, CallResult::Heard);
        }
    }
    Ok(())
}

/// Tells every agent waiting on the call what the person answered.
async fn tell_askers(core: &Arc<Core>, call: &PersonCall, typed: Option<String>) {
    let Some(said) = said(call, typed) else {
        return;
    };
    let text = match call.answer.as_ref().map(|answer| &answer.by) {
        Some(CallClient::Teammate { name, .. }) => format!(
            "{name} answered (forwarded by you) for \"{}\":\n{said}",
            call.question
        ),
        _ => format!("The person answered \"{}\":\n{said}", call.question),
    };
    tell(core, call, &text).await;
}

/// What the person answered, in words: the option they picked and what they typed with it.
fn said(call: &PersonCall, typed: Option<String>) -> Option<String> {
    let answer = call.answer.as_ref()?;
    let picked = (answer.option.iter().chain(&answer.options))
        .filter_map(|id| call.options.iter().find(|option| option.id == *id))
        .map(|option| option.label.clone());
    let said: Vec<String> = picked.chain(typed).collect();
    (!said.is_empty()).then(|| said.join("\n\n"))
}

pub(super) async fn after_restart(core: &Arc<Core>, left: AfterStart) {
    let said = [
        (
            left.lapsed,
            "Sikemux restarted before the person's yes to \"{}\" was used, so it lapsed. Try it again when you need it; that asks them again.",
        ),
        (
            left.interrupted,
            "Sikemux restarted while your action ran after the person's yes to \"{}\", so it may have run. Check what happened before you try it again.",
        ),
    ];
    for (ids, words) in said {
        for id in ids {
            if let Some(call) = call_any(core, &id) {
                let text = words.replace("{}", &call.question);
                tell(core, &call, &text).await;
            }
        }
    }
    for id in left.undelivered {
        redeliver(core, &id).await;
    }
    if !left.updating.is_empty() {
        let listed = (core.repo_above().roster_listed)(core);
        let (any_changed, stopped_from_updating) = core
            .person_calls()
            .recover_updating_after_restart(|agent_id| {
                let local_running = listed.iter().any(|agent| {
                    agent.agent_id == agent_id
                        && matches!(
                            agent.reach,
                            crate::server::listed::Reach::Chat
                                | crate::server::listed::Reach::Terminal
                                | crate::server::listed::Reach::Remote
                        )
                        && matches!(agent.status, AgentStatus::Working | AgentStatus::Starting)
                });
                local_running
                    || matches!(
                        (core.repo_above().foreign_status)(core, agent_id),
                        Some(AgentStatus::Working | AgentStatus::Starting)
                    )
            });
        if any_changed {
            (core.repo_above().person_calls_updating_recovered)(core, stopped_from_updating);
        }
    }
    core.person_calls().changed(core);
}

fn call_any(core: &Core, id: &str) -> Option<PersonCall> {
    kept(&core.person_calls().book.locked(), id).map(|kept| kept.call.clone())
}

/// Tells every agent waiting on the call, waiting for any that has stopped.
async fn tell(core: &Arc<Core>, call: &PersonCall, text: &str) {
    for asker in std::iter::once(&call.asker).chain(&call.joined) {
        if asker.agent_id.is_empty() {
            continue;
        }
        let to = asker.agent_id.clone();
        let _ = (core.repo_above().messages_for_person_waiting)(core, to, text.to_owned()).await;
    }
}

async fn redeliver(core: &Arc<Core>, id: &str) {
    let Some((call, source)) = kept(&core.person_calls().book.locked(), id)
        .map(|kept| (kept.call.clone(), kept.source.clone()))
    else {
        return;
    };
    let Some(answer) = &call.answer else {
        return;
    };
    let typed = answer.note.clone().or(answer.words.clone());
    let picked = answer.option.is_some() || !answer.options.is_empty();
    if let Source::Question(_) = source {
        let questions = core.person_calls().questions_of(id);
        let open = (questions.iter())
            .any(|question| (core.repo_above().questions_is_open)(core, question));
        if !open {
            let text = match said(&call, typed.clone()) {
                Some(said) => format!(
                    "The person answered \"{}\" as Sikemux restarted, and the answer may not have reached you:\n{said}",
                    call.question
                ),
                None => format!(
                    "The person answered \"{}\" as Sikemux restarted, and the answer was not kept. Ask them again if you still need it.",
                    call.question
                ),
            };
            tell(core, &call, &text).await;
            core.person_calls().settle(id, CallResult::Heard);
            return;
        }
        if !picked && typed.is_none() {
            core.person_calls().reopen(id);
            return;
        }
    }
    if let Err(error) = deliver(core, &call, &source, typed, Vec::new(), None).await {
        core.person_calls().reopen(id);
        if error.kind == Some(ErrorKind::NotPending) {
            core.person_calls().settle(id, CallResult::Withdrawn);
        }
    }
}
