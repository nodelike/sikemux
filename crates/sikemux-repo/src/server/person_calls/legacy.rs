use std::sync::Arc;

use sikemux_calls::questions::{AnswerParams, AnswersParams};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallAnswer, CallClient, CallKind, CallParams, CallResult, PersonCall};

use super::delivery::call_of;
use super::{client_of, gone, raised_by, Source, NOT_A_CLIENT};
use crate::server::access::Peer;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::{Core, CoreResult};

fn answered_before(
    core: &Core,
    (peer, client): (&Peer, CallClient),
    source: &Source,
    answer: impl FnOnce(&PersonCall, CallClient) -> CallAnswer,
) -> CoreResult<Option<String>> {
    let Some(id) = core.person_calls().id_of(source) else {
        let settled =
            (core.person_calls().book.locked().iter()).any(|kept| raised_by(kept, source));
        return match settled {
            true => Err(gone()),
            false => Ok(None),
        };
    };
    let call = call_of(core, &id)?;
    if call.kind == CallKind::Money {
        core.remote().may_sign(peer)?;
    }
    let given = answer(&call, client);
    core.person_calls().take_answer(&id, given)?;
    if let Err(error) = core.person_calls().starting_on_yes(&id) {
        return Err(core.person_calls().unanswer(core, &id, error));
    }
    core.person_calls().changed(core);
    Ok(Some(id))
}

/// `answerQuestion` and `answerQuestions`, from clients released before calls: each answer is its
/// call's.
pub async fn answer_questions(
    core: &Arc<Core>,
    peer: &Peer,
    given: AnswersParams,
) -> CoreResult<()> {
    let client = client_of(peer).ok_or(NOT_A_CLIENT)?;
    answer_questions_by(core, (peer, client), given).await
}

async fn answer_questions_by(
    core: &Arc<Core>,
    by: (&Peer, CallClient),
    given: AnswersParams,
) -> CoreResult<()> {
    if !(given.answers.iter()).all(|params| (core.repo_above().questions_is_open)(core, &params.id))
    {
        return Err(gone());
    }
    let answered: Vec<&str> = given
        .answers
        .iter()
        .map(|params| params.id.as_str())
        .collect();
    let mut joined = Vec::new();
    for params in &given.answers {
        let Some(call) = core
            .person_calls()
            .id_of(&Source::Question(params.id.clone()))
        else {
            continue;
        };
        let waiting = core.person_calls().questions_of(&call);
        for id in waiting
            .into_iter()
            .filter(|id| !answered.contains(&id.as_str()))
        {
            joined.push(AnswerParams {
                id,
                answer: params.answer.clone(),
                paths: params.paths.clone(),
                choice: params.choice,
                ..AnswerParams::default()
            });
        }
    }
    let mut taken = Vec::new();
    for params in &given.answers {
        let taken_now = answered_before(
            core,
            by.clone(),
            &Source::Question(params.id.clone()),
            |call, by| {
                let option = |index: usize| call.options.get(index).map(|option| option.id.clone());
                let typed =
                    (params.answer.clone()).filter(|text| !text.trim().is_empty() && !call.secret);
                let picked = params.choice.is_some();
                CallAnswer {
                    option: params.choice.and_then(option),
                    options: Vec::new(),
                    note: typed.clone().filter(|_| picked),
                    words: typed.filter(|_| !picked),
                    none: false,
                    by,
                    at: epoch_ms(),
                    waited_ms: epoch_ms().saturating_sub(call.raised_at),
                }
            },
        );
        match taken_now {
            Ok(id) => taken.extend(id),
            Err(error) => {
                taken
                    .iter()
                    .for_each(|id: &String| core.person_calls().reopen(id));
                return Err(error);
            }
        }
    }
    match (core.repo_above().questions_answer_all)(core, given).await {
        Ok(()) => {
            for params in joined {
                let _ = (core.repo_above().questions_answer)(core, params).await;
            }
            for id in &taken {
                core.person_calls().settle(id, CallResult::Heard);
            }
            core.person_calls().changed(core);
            Ok(())
        }
        Err(error) => {
            taken.iter().for_each(|id| core.person_calls().reopen(id));
            core.person_calls().changed(core);
            Err(error.into())
        }
    }
}

/// What an earlier release's Not mine sends. Nothing is handed back now: the person answers.
pub async fn not_mine(_core: &Arc<Core>, _peer: &Peer, _params: CallParams) -> CoreResult<()> {
    Err("Nothing is handed back: answer it, or tell the agent in its chat".into())
}
