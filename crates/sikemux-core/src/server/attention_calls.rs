use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use sikemux_calls::attention::{FlushDeckParams, FlushDeckResult, ReleaseBundleParams};
use sikemux_plugin_api::vault::{as_caller, Caller};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_repo::server::attention::OutboundSendRecord;
use sikemux_repo::server::repo_state::RepoParts;
use sikemux_view::attention::{
    AttentionLane, AttentionPolicy, AttentionSnapshot, AttentionStateView,
};
use sikemux_view::calls::{AnswerCallParams, PersonCall};

use crate::server::changed::{ChangedCore, What};
use crate::server::connection::blocking;

use super::access::Peer;
use super::{approvals, person_calls, plugins, Core, CoreError, CoreResult};

const FAILED_BUNDLE_RETRY_MS: u64 = 60_000;

#[derive(Default)]
struct BundleFlushState {
    in_flight: HashSet<String>,
    scheduled: Vec<(Weak<Core>, u64)>,
}

fn bundle_flush_state() -> &'static Mutex<BundleFlushState> {
    static STATE: OnceLock<Mutex<BundleFlushState>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

struct InFlightBundleGuard(Option<String>);

impl InFlightBundleGuard {
    fn try_acquire(id: &str) -> Option<Self> {
        let mut state = bundle_flush_state().locked();
        if state.in_flight.insert(id.to_owned()) {
            Some(Self(Some(id.to_owned())))
        } else {
            None
        }
    }
}

impl Drop for InFlightBundleGuard {
    fn drop(&mut self) {
        if let Some(id) = self.0.take() {
            bundle_flush_state().locked().in_flight.remove(&id);
        }
    }
}

pub(crate) fn snapshot(core: &Core, calls: &[PersonCall]) -> AttentionSnapshot {
    approvals::prune_dropped_holds(core);
    maybe_spawn_due_flush(core);
    let now = epoch_ms();
    let taste_today = person_calls::taste_answered_today(core, now);
    let week = person_calls::week_stats(core, now);
    let teammate_asks_held = super::teammate_asks::held_count(core);
    core.attention()
        .snapshot(calls, taste_today, week, teammate_asks_held, now)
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

pub(crate) async fn release_bundle(
    core: &Arc<Core>,
    params: ReleaseBundleParams,
) -> CoreResult<()> {
    let Some(bundle) = core.attention().get_bundle(&params.id) else {
        return Err(CoreError::from(
            "that bundled outbound send no longer exists",
        ));
    };
    if params.discard {
        core.attention().remove_bundle(&params.id);
        core.changed(What::View);
        return Ok(());
    }
    let Some(_guard) = InFlightBundleGuard::try_acquire(&params.id) else {
        return Err(CoreError::from(
            "that bundled outbound send is already being released",
        ));
    };
    let raw_agent_id =
        (!bundle.shown.agent_id.is_empty()).then_some(bundle.shown.agent_id.as_str());
    plugins::check_org_viewer_git_pr_write_for_context(
        core,
        raw_agent_id,
        &bundle.shown.project,
        &bundle.shown.tool,
        &bundle.arguments,
    )
    .map_err(CoreError::from)?;
    let caller = Caller {
        agent: bundle.caller_agent.clone(),
        ..Default::default()
    };
    as_caller(
        caller,
        plugins::run_agent_tool(
            core,
            raw_agent_id,
            &bundle.shown.project,
            &bundle.shown.tool,
            bundle.arguments.clone(),
        ),
    )
    .await
    .map_err(CoreError::from)?;
    if core.attention().remove_bundle(&params.id).is_some() {
        core.attention().record_send(OutboundSendRecord {
            at: epoch_ms(),
            plugin: bundle.shown.plugin,
            tool: bundle.shown.tool,
            scope: bundle.shown.scope,
            target: bundle.shown.target,
            agent_id: bundle.shown.agent_id,
            project: bundle.shown.project,
        });
    }
    core.changed(What::View);
    Ok(())
}

/// Schedules a background flush when a bundled outbound item reaches `release_at`.
pub(crate) fn schedule_bundle_flush(core: &Arc<Core>, release_at: u64) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let should_spawn = {
        let mut state = bundle_flush_state().locked();
        state.scheduled.retain(|(weak, _)| weak.strong_count() > 0);
        if let Some((_, existing_at)) = state
            .scheduled
            .iter_mut()
            .find(|(weak, _)| weak.as_ptr() == Arc::as_ptr(core))
        {
            if release_at < *existing_at {
                *existing_at = release_at;
                true
            } else {
                false
            }
        } else {
            state.scheduled.push((Arc::downgrade(core), release_at));
            true
        }
    };
    if !should_spawn {
        return;
    }
    let weak = Arc::downgrade(core);
    runtime.spawn(async move {
        let delay_ms = release_at.saturating_sub(epoch_ms());
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        let Some(core) = weak.upgrade() else {
            return;
        };
        {
            let mut state = bundle_flush_state().locked();
            state.scheduled.retain(|(entry, at)| {
                entry.strong_count() > 0
                    && !(entry.as_ptr() == Arc::as_ptr(&core) && *at == release_at)
            });
        }
        flush_due_bundles(&core).await;
        if let Some(next_at) = core.attention().next_bundle_release_at() {
            schedule_bundle_flush(&core, next_at);
        }
    });
}

pub(crate) fn maybe_spawn_due_flush(core: &Core) {
    let Some(next_at) = core.attention().next_bundle_release_at() else {
        return;
    };
    let Some(arc) = core.arc() else {
        return;
    };
    schedule_bundle_flush(&arc, next_at);
}

pub(crate) async fn flush_due_bundles(core: &Arc<Core>) -> usize {
    let now = epoch_ms();
    let due = core.attention().due_bundles(now);
    let mut flushed = 0usize;
    let mut changed = false;
    for bundle in due {
        let Some(_guard) = InFlightBundleGuard::try_acquire(&bundle.shown.id) else {
            continue;
        };
        let raw_agent_id =
            (!bundle.shown.agent_id.is_empty()).then_some(bundle.shown.agent_id.as_str());
        if plugins::check_org_viewer_git_pr_write_for_context(
            core,
            raw_agent_id,
            &bundle.shown.project,
            &bundle.shown.tool,
            &bundle.arguments,
        )
        .is_err()
        {
            if core.attention().remove_bundle(&bundle.shown.id).is_some() {
                changed = true;
            }
            continue;
        }
        let caller = Caller {
            agent: bundle.caller_agent.clone(),
            ..Default::default()
        };
        match as_caller(
            caller,
            plugins::run_agent_tool(
                core,
                raw_agent_id,
                &bundle.shown.project,
                &bundle.shown.tool,
                bundle.arguments.clone(),
            ),
        )
        .await
        {
            Ok(_) => {
                if core.attention().remove_bundle(&bundle.shown.id).is_some() {
                    core.attention().record_send(OutboundSendRecord {
                        at: epoch_ms(),
                        plugin: bundle.shown.plugin,
                        tool: bundle.shown.tool,
                        scope: bundle.shown.scope,
                        target: bundle.shown.target,
                        agent_id: bundle.shown.agent_id,
                        project: bundle.shown.project,
                    });
                    flushed += 1;
                    changed = true;
                }
            }
            Err(_) => {
                core.attention().defer_bundle(
                    &bundle.shown.id,
                    epoch_ms().saturating_add(FAILED_BUNDLE_RETRY_MS),
                );
            }
        }
    }
    if changed {
        core.changed(What::View);
    }
    flushed
}

fn build_state(core: &Core) -> AttentionStateView {
    approvals::prune_dropped_holds(core);
    maybe_spawn_due_flush(core);
    let now = epoch_ms();
    let calls = person_calls::shown(core);
    let snap = snapshot(core, &calls);
    let outbound = core.attention().outbound_summary(now);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use serde_json::json;
    use sikemux_repo::server::attention::StoredBundle;
    use sikemux_view::attention::{BundledOutbound, OutboundScope};

    #[tokio::test]
    async fn release_bundle_keeps_bundle_when_plugin_call_fails() {
        let core = Core::new(Default::default(), None).unwrap();
        core.attention().queue_bundle(StoredBundle {
            shown: BundledOutbound {
                id: "bundle-keep".into(),
                plugin: "mcp.slack".into(),
                tool: "slack_send_message".into(),
                scope: OutboundScope::Channel,
                target: "channel:mcp.slack:#general".into(),
                summary: "hello".into(),
                agent_id: "a1".into(),
                project: "/repo".into(),
                at: 1000,
                release_at: 2000,
            },
            arguments: json!({ "channel": "#general", "text": "hello" }),
            caller_agent: Some("@Agent".into()),
        });

        let err = release_bundle(
            &core,
            ReleaseBundleParams {
                id: "bundle-keep".into(),
                discard: false,
            },
        )
        .await;
        assert!(err.is_err(), "missing plugins must fail release_bundle");
        assert!(
            core.attention().get_bundle("bundle-keep").is_some(),
            "bundle must not be deleted when run_agent_tool fails"
        );

        release_bundle(
            &core,
            ReleaseBundleParams {
                id: "bundle-keep".into(),
                discard: true,
            },
        )
        .await
        .unwrap();
        assert!(core.attention().get_bundle("bundle-keep").is_none());
    }
}
