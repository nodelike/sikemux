use std::sync::Arc;

use sikemux_calls::attention::{FlushDeckParams, FlushDeckResult, ReleaseBundleParams};
use sikemux_process::clock::epoch_ms;
use sikemux_repo::server::repo_state::RepoParts;
use sikemux_view::attention::{
    AttentionLane, AttentionPolicy, AttentionSnapshot, AttentionStateView,
};
use sikemux_view::calls::{AnswerCallParams, PersonCall};

use crate::server::changed::{ChangedCore, What};
use crate::server::connection::blocking;

use super::access::Peer;
use super::{person_calls, Core, CoreResult};

pub(crate) fn snapshot(core: &Core, calls: &[PersonCall]) -> AttentionSnapshot {
    let now = epoch_ms();
    let taste_today = person_calls::taste_answered_today(core, now);
    let week = person_calls::week_stats(core, now);
    core.attention().snapshot(calls, taste_today, week, 0, now)
}

pub(crate) async fn state(core: &Arc<Core>) -> CoreResult<AttentionStateView> {
    let core = core.clone();
    blocking(move || Ok(build_state(&core))).await
}

pub(crate) async fn set_policy(
    core: &Arc<Core>,
    policy: AttentionPolicy,
) -> CoreResult<AttentionStateView> {
    let core = core.clone();
    blocking(move || {
        core.attention().set_policy(policy);
        core.changed(What::View);
        Ok(build_state(&core))
    })
    .await
}

pub(crate) async fn flush_deck(
    core: &Arc<Core>,
    peer: &Peer,
    params: FlushDeckParams,
) -> CoreResult<FlushDeckResult> {
    let now = epoch_ms();
    let calls = {
        let core = core.clone();
        blocking(move || Ok(person_calls::shown(&core))).await?
    };
    let deck_calls: Vec<PersonCall> = calls
        .into_iter()
        .filter(|call| {
            call.waits_on_person()
                && call.lane == AttentionLane::DecisionDeck
                && params
                    .project
                    .as_deref()
                    .is_none_or(|proj| call.project == proj)
        })
        .collect();
    let released = deck_calls.len() as u32;
    core.attention().flush_deck_through(now);
    let mut accepted: u32 = 0;
    if params.accept_picks {
        for call in deck_calls {
            if call.multi || call.tab.is_some() {
                continue;
            }
            let Some(pick) = call.pick.clone() else {
                continue;
            };
            let answer = AnswerCallParams {
                id: call.id,
                option: Some(pick),
                ..AnswerCallParams::default()
            };
            if person_calls::answer(core, peer, answer).await.is_ok() {
                accepted = accepted.saturating_add(1);
            }
        }
    }
    core.changed(What::View);
    Ok(FlushDeckResult { released, accepted })
}

// phone-compat: 0.2.4
pub(crate) async fn release_bundle(
    _core: &Arc<Core>,
    _params: ReleaseBundleParams,
) -> CoreResult<()> {
    Ok(())
}

fn build_state(core: &Core) -> AttentionStateView {
    let calls = person_calls::shown(core);
    let snap = snapshot(core, &calls);
    let outbound = core.attention().outbound_summary();
    let deck_calls = calls
        .into_iter()
        .filter(|call| call.waits_on_person() && call.lane == AttentionLane::DecisionDeck)
        .collect();
    AttentionStateView {
        snapshot: snap,
        outbound,
        deck_calls,
    }
}
