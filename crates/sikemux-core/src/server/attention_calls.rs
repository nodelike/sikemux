use std::sync::Arc;

use sikemux_calls::attention::{FlushDeckParams, FlushDeckResult, ReleaseBundleParams};
use sikemux_process::clock::epoch_ms;
use sikemux_repo::server::attention::is_deck_queued;
use sikemux_repo::server::repo_state::RepoParts;
use sikemux_view::attention::{AttentionPolicy, AttentionSnapshot, AttentionStateView};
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
    let calls = {
        let core = core.clone();
        blocking(move || Ok(person_calls::shown(&core))).await?
    };
    let deck_calls: Vec<PersonCall> = calls
        .into_iter()
        .filter(|call| {
            is_deck_queued(call)
                && params
                    .project
                    .as_deref()
                    .is_none_or(|proj| call.project == proj)
        })
        .collect();
    let released = deck_calls.len() as u32;
    if let Some(max_raised) = deck_calls.iter().map(|call| call.raised_at).max() {
        core.attention().flush_deck_through(max_raised);
    }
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
    if released > 0 {
        core.changed(What::View);
    }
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
    let deck_calls = calls.into_iter().filter(is_deck_queued).collect();
    AttentionStateView {
        snapshot: snap,
        outbound,
        deck_calls,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use sikemux_repo::server::attention::local_midnight_ms;
    use sikemux_view::calls::CallAsker;

    fn raise_taste_ask(core: &Core, question: &str) {
        let raise = person_calls::Raise {
            project: "/repo".to_owned(),
            asker: CallAsker {
                agent_id: "agent-1".to_owned(),
                name: "Agent".to_owned(),
                cli: "claude".to_owned(),
                chief: false,
            },
            question: question.to_owned(),
            context: None,
            options: Vec::new(),
            pick: None,
            against: None,
            evidence: Vec::new(),
            action: None,
            brief: None,
            place: None,
            key: None,
            yes: None,
        };
        person_calls::raise(core, raise).expect("raise taste ask");
    }

    #[tokio::test]
    async fn flush_deck_clears_deck_queued_and_is_idempotent() {
        let core = Core::new(sikemux_wire::protocol::BuildIdentity::default(), None).expect("core");
        let now = epoch_ms();
        let cur_min = ((now.saturating_sub(local_midnight_ms(now))) / 60_000) % 1440;
        let future_window = ((cur_min + 180) % 1440) as u16;

        let mut policy = core.attention().policy();
        policy.quiet_hours_enabled = false;
        policy.batch_all_taste_asks = true;
        policy.deck_windows_min = vec![future_window];
        core.attention().set_policy(policy);

        raise_taste_ask(&core, "First taste choice");
        raise_taste_ask(&core, "Second taste choice");

        let before = state(&core).await.expect("state before flush");
        assert_eq!(before.snapshot.deck_queued, 2);
        assert_eq!(before.deck_calls.len(), 2);

        let first = flush_deck(&core, &Peer::App, FlushDeckParams::default())
            .await
            .expect("first flush");
        assert_eq!(first.released, 2);
        assert_eq!(first.accepted, 0);

        let after = state(&core).await.expect("state after flush");
        assert_eq!(after.snapshot.deck_queued, 0);
        assert!(after.deck_calls.is_empty());

        let second = flush_deck(&core, &Peer::App, FlushDeckParams::default())
            .await
            .expect("second flush");
        assert_eq!(second.released, 0);
        assert_eq!(second.accepted, 0);
    }
}
