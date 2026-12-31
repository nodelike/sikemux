//! Why a linked host is out of reach, or why this one is, as one chain every client draws:
//! this host's remote access, its network, its account, then the path to the other host,
//! that host's core and whether it takes this one as linked. Steps after the first that
//! failed are unchecked, since each needs the one before.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use iroh::Watcher;
pub use sikemux_calls::diagnosis::DiagnosisParams;
use sikemux_view::host_stats::{
    ConnectionPath, DiagnosisStep, HostDiagnosis, ReachStep, StepState, StepWhy,
};
use sikemux_wire::protocol::AccountLinkState;

use super::hosts::{DialFailure, DialState};
use super::Core;

pub(crate) fn diagnose(core: &Core, params: DiagnosisParams) -> HostDiagnosis {
    let server = core.servers().personal_default();
    let status = server.remote.status();
    let endpoint = server.remote.endpoint();
    let relay_up = endpoint.as_ref().is_some_and(|endpoint| {
        (endpoint.home_relay_status().get().iter()).any(|relay| relay.is_connected())
    });
    let tailnet_up = core.tailscale().is_connected();
    let known_tailnet_ips = core.tailscale().known_peer_ips();
    let account = status.account.as_ref().map(|link| link.state);
    let dialed = params
        .host
        .as_deref()
        .map(|host| core.hosts().dial_state(host, &known_tailnet_ips));
    let direct_connected = matches!(
        dialed,
        Some(DialState::Connected {
            path: ConnectionPath::Direct | ConnectionPath::Tailscale,
        })
    );
    let mut steps = vec![
        match status.enabled && endpoint.is_some() {
            true => passed(ReachStep::RemoteAccess),
            false => failed(ReachStep::RemoteAccess, StepWhy::Off),
        },
        match relay_up || account == Some(AccountLinkState::Live) || tailnet_up || direct_connected
        {
            true => passed(ReachStep::Online),
            false => failed(ReachStep::Online, StepWhy::NoRelay),
        },
        match (status.owner.as_ref(), account) {
            (None, _) => failed(ReachStep::Account, StepWhy::SignedOut),
            (_, Some(AccountLinkState::Live)) => passed(ReachStep::Account),
            (_, Some(AccountLinkState::Removed)) => {
                failed(ReachStep::Account, StepWhy::RemovedFromAccount)
            }
            (_, Some(AccountLinkState::Offline)) => {
                failed(ReachStep::Account, StepWhy::AccountOffline)
            }
            _ => unchecked(ReachStep::Account),
        },
    ];
    let (mut since, mut tries) = (None, 0);
    if let Some(dialed) = &dialed {
        if let DialState::Down {
            since: down_since,
            failures,
            ..
        } = dialed
        {
            since = Some(*down_since);
            tries = *failures;
        }
        steps.extend(other_host(dialed));
    }
    chain(&mut steps);
    HostDiagnosis {
        host: params.host,
        steps,
        since,
        tries,
    }
}

/// The steps on the way to another host, from how this host last fared dialing it.
fn other_host(dialed: &DialState) -> [DiagnosisStep; 3] {
    let path_step = |path: ConnectionPath| DiagnosisStep {
        relay: Some(matches!(path, ConnectionPath::Relayed)),
        path: Some(path),
        ..passed(ReachStep::Path)
    };
    match dialed {
        DialState::Connected { path } => [
            path_step(*path),
            passed(ReachStep::Core),
            passed(ReachStep::Accepted),
        ],
        DialState::Down {
            last: Some(answered @ (DialFailure::NotLinked | DialFailure::Closed)),
            ..
        } => [
            DiagnosisStep {
                relay: None,
                path: None,
                ..passed(ReachStep::Path)
            },
            passed(ReachStep::Core),
            failed(
                ReachStep::Accepted,
                match answered {
                    DialFailure::NotLinked => StepWhy::NotLinked,
                    _ => StepWhy::Closed,
                },
            ),
        ],
        DialState::Down {
            last: Some(failure @ (DialFailure::NoAddress | DialFailure::NoAnswer)),
            ..
        } => [
            failed(
                ReachStep::Path,
                match failure {
                    DialFailure::NoAddress => StepWhy::NoAddress,
                    _ => StepWhy::NoAnswer,
                },
            ),
            unchecked(ReachStep::Core),
            unchecked(ReachStep::Accepted),
        ],
        _ => [
            unchecked(ReachStep::Path),
            unchecked(ReachStep::Core),
            unchecked(ReachStep::Accepted),
        ],
    }
}

/// Leaves every step after the first failed one unchecked, since each needs the one before.
fn chain(steps: &mut [DiagnosisStep]) {
    let Some(first) = steps
        .iter()
        .position(|step| step.state == StepState::Failed)
    else {
        return;
    };
    for step in steps.iter_mut().skip(first + 1) {
        *step = unchecked(step.step);
    }
}

fn passed(step: ReachStep) -> DiagnosisStep {
    DiagnosisStep {
        step,
        state: StepState::Passed,
        relay: None,
        path: None,
        why: None,
    }
}

fn failed(step: ReachStep, why: StepWhy) -> DiagnosisStep {
    DiagnosisStep {
        step,
        state: StepState::Failed,
        relay: None,
        path: None,
        why: Some(why),
    }
}

fn unchecked(step: ReachStep) -> DiagnosisStep {
    DiagnosisStep {
        step,
        state: StepState::Unchecked,
        relay: None,
        path: None,
        why: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::remote;
    use crate::server::ServerCore;
    use iroh::SecretKey;
    use sikemux_wire::protocol::BuildIdentity;

    #[test]
    fn other_host_exposes_connection_path_and_relay_flag() {
        for (path, expect_relay) in [
            (ConnectionPath::Tailscale, false),
            (ConnectionPath::Direct, false),
            (ConnectionPath::Relayed, true),
        ] {
            let steps = other_host(&DialState::Connected { path });
            assert_eq!(steps[0].step, ReachStep::Path);
            assert_eq!(steps[0].state, StepState::Passed);
            assert_eq!(steps[0].path, Some(path));
            assert_eq!(steps[0].relay, Some(expect_relay));
            assert_eq!(steps[1].state, StepState::Passed);
            assert_eq!(steps[2].state, StepState::Passed);
        }
    }

    #[tokio::test]
    async fn diagnose_passes_online_when_tailnet_is_connected_without_relay() {
        let core = Core::new(BuildIdentity::default(), None).expect("core");
        core.servers().primary().remote.stand_in(
            SecretKey::generate(),
            Some("user_diag"),
            Vec::new(),
        );
        core.servers().primary().remote.listen_on_loopback();
        remote::set_enabled(&core, true).await.expect("enable");

        // Without Tailscale or a live relay, ReachStep::Online fails with NoRelay.
        let before = diagnose(&core, DiagnosisParams { host: None });
        let online_before = before
            .steps
            .iter()
            .find(|s| s.step == ReachStep::Online)
            .unwrap();
        assert_eq!(online_before.state, StepState::Failed);
        assert_eq!(online_before.why, Some(StepWhy::NoRelay));

        // Once Tailscale is connected, ReachStep::Online passes even with zero relays.
        let snapshot = crate::server::tailscale::status::parse_status(
            serde_json::json!({
                "BackendState": "Running",
                "Self": { "ID": "nSelf", "UserID": 42, "TailscaleIPs": ["100.64.0.1"] }
            })
            .to_string()
            .as_bytes(),
        )
        .expect("parse");
        core.tailscale().apply_snapshot(&core, snapshot);

        let after = diagnose(&core, DiagnosisParams { host: None });
        let online_after = after
            .steps
            .iter()
            .find(|s| s.step == ReachStep::Online)
            .unwrap();
        assert_eq!(online_after.state, StepState::Passed);
        assert_eq!(online_after.why, None);

        remote::stop(&core).await;
    }
}
