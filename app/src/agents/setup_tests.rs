use super::{windows_sheet_startup, within, Found, Setup};
use sikemux_view::agent_accounts::CliStatus as AgentStatus;

fn sample_found(kind: &str) -> Found {
    Found {
        kind: kind.to_owned(),
        label: kind.to_owned(),
        about: String::new(),
        free_models: false,
        install: Some("install".to_owned()),
        login: None,
        login_env: std::collections::BTreeMap::new(),
        program: None,
        status: AgentStatus::Missing,
        version: None,
        running: Vec::new(),
        latest: None,
        updating: None,
        unlocks: Vec::new(),
    }
}

#[test]
fn windows_sheet_startup_suppresses_progress_and_exits_with_status() {
    let command = "irm https://claude.ai/install.ps1 | iex";
    let script = windows_sheet_startup(command);

    let progress = script
        .find("$ProgressPreference = 'SilentlyContinue'")
        .expect("progress bar suppression must be set");
    let body = script
        .find(command)
        .expect("install command must be embedded");
    assert!(
        progress < body,
        "progress suppression must run before irm/Expand-Archive"
    );
    assert!(script.contains("$ErrorActionPreference = 'Stop'"));
    assert!(script.contains("$global:LASTEXITCODE = 0"));
    assert!(script.contains("try {\nirm https://claude.ai/install.ps1 | iex\n} catch {"));
    assert!(script.contains("[Console]::Error.WriteLine($_)"));
    assert!(script.contains("exit $LASTEXITCODE"));
    assert!(script.contains("exit 1"));
    assert!(script.ends_with("\nexit 0"));
}

#[test]
fn within_returns_timeout_error_for_hanging_request() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let timed_out: Result<(), String> = runtime.block_on(within(
        std::future::pending(),
        std::future::ready(()),
        "timed out",
    ));
    assert_eq!(timed_out.unwrap_err(), "timed out");

    let answered: Result<usize, String> = runtime.block_on(within(
        std::future::ready(Ok(3)),
        std::future::pending(),
        "timed out",
    ));
    assert_eq!(answered.unwrap(), 3);
}

#[test]
fn local_agents_load_independently_and_record_retryable_error_on_failure() {
    let mut setup = Setup::default();
    let gen1 = setup.begin_read(&["mac-host".to_owned()]);
    assert!(setup.checking);
    assert!(setup.load_error.is_none());

    assert!(setup.apply_local_result(gen1, Err("core offline".to_owned())));
    assert!(!setup.checking);
    assert!(setup.found.is_none());
    assert_eq!(setup.load_error.as_deref(), Some("core offline"));

    let gen2 = setup.begin_read(&["mac-host".to_owned()]);
    assert!(setup.load_error.is_none());
    assert!(setup.apply_local_result(gen2, Ok(vec![sample_found("antigravity")])));
    assert!(!setup.checking);
    assert_eq!(setup.found.as_ref().map(Vec::len), Some(1));
    assert!(setup.elsewhere.is_empty());

    // Stale answers from an earlier read are ignored.
    assert!(!setup.apply_local_result(gen1, Ok(Vec::new())));
    assert_eq!(setup.found.as_ref().map(Vec::len), Some(1));

    // A later refresh failure keeps the already loaded local agents instead of blanking them.
    let gen3 = setup.begin_read(&["mac-host".to_owned()]);
    assert!(setup.apply_local_result(gen3, Err("transient error".to_owned())));
    assert_eq!(setup.found.as_ref().map(Vec::len), Some(1));
    assert!(setup.load_error.is_none());

    // Remote host results populate elsewhere independently.
    assert!(setup.apply_remote_result(gen3, "mac-host".to_owned(), vec![sample_found("claude")]));
    assert_eq!(setup.elsewhere.len(), 1);
    assert_eq!(setup.elsewhere[0].host, "mac-host");
}

#[test]
fn remote_install_state_tracks_start_progress_failure_and_completion() {
    use crate::hosts::Place;
    use sikemux_calls::agent_updates::Updating;

    let mut setup = Setup::default();
    let host = "temple".to_owned();
    let place = Place::Account(host.clone());
    let gen = setup.begin_read(std::slice::from_ref(&host));

    let mut agy = sample_found("antigravity");
    agy.status = AgentStatus::Missing;
    let mut claude = sample_found("claude");
    claude.status = AgentStatus::Ready { account: None };
    claude.updating = Some(Updating::Running {
        said: Some("Updating Claude...".to_owned()),
    });
    assert!(setup.apply_remote_result(gen, host.clone(), vec![agy, claude]));

    // Updating an already-installed CLI does not report as an install.
    assert!(setup.installing_on(&place, "claude").is_none());
    assert!(setup.installing_on(&place, "antigravity").is_none());

    // Starting an install shows Running immediately, and stays Running across RPC Ok until
    // the next agentSetup snapshot arrives.
    setup.note_remote_install_started(host.clone(), "antigravity".to_owned());
    assert_eq!(
        setup.installing_on(&place, "antigravity"),
        Some(super::Installing::Running)
    );
    setup.note_remote_install_rpc(&host, "antigravity", Ok(()));
    assert_eq!(
        setup.installing_on(&place, "antigravity"),
        Some(super::Installing::Running)
    );

    // Live server progress takes over on the next remote snapshot.
    let mut running_agy = sample_found("antigravity");
    running_agy.status = AgentStatus::Missing;
    running_agy.updating = Some(Updating::Running {
        said: Some("Installing agy".to_owned()),
    });
    assert!(setup.apply_remote_result(gen, host.clone(), vec![running_agy]));
    assert_eq!(
        setup.installing_on(&place, "antigravity"),
        Some(super::Installing::Running)
    );
    assert_eq!(
        setup.install_detail_on(&place, "antigravity"),
        Some("Installing agy")
    );

    // Server install failure surfaces its reason.
    let mut failed_agy = sample_found("antigravity");
    failed_agy.status = AgentStatus::Missing;
    failed_agy.updating = Some(Updating::Failed {
        reason: "network unreachable".to_owned(),
    });
    assert!(setup.apply_remote_result(gen, host.clone(), vec![failed_agy]));
    assert_eq!(
        setup.installing_on(&place, "antigravity"),
        Some(super::Installing::Failed)
    );
    assert_eq!(
        setup.install_detail_on(&place, "antigravity"),
        Some("network unreachable")
    );

    // Once installed (even if signed out), installing_on clears.
    let mut installed_agy = sample_found("antigravity");
    installed_agy.status = AgentStatus::signed_out();
    assert!(setup.apply_remote_result(gen, host.clone(), vec![installed_agy]));
    assert!(setup.installing_on(&place, "antigravity").is_none());

    // An RPC-level refusal (before server starts) is surfaced as Failed with its message.
    setup.note_remote_install_started(host.clone(), "antigravity".to_owned());
    setup.note_remote_install_rpc(&host, "antigravity", Err("owner only".to_owned()));
    assert_eq!(
        setup.installing_on(&place, "antigravity"),
        Some(super::Installing::Failed)
    );
    assert_eq!(
        setup.install_detail_on(&place, "antigravity"),
        Some("owner only")
    );
}

#[test]
fn sign_in_sheet_surfaces_signed_out_reason_and_allows_retry() {
    use super::{signing_in, state, Phase};
    use crate::reads::Catalog;

    let mut agy = sample_found("antigravity");
    agy.label = "Antigravity".to_owned();
    agy.login = Some(vec![
        "agy".to_owned(),
        "acp".to_owned(),
        "--login".to_owned(),
    ]);

    let mut sheet = signing_in(&Catalog::default(), &agy, None).expect("sign-in sheet");
    sheet.phase = Phase::Done(Some(AgentStatus::SignedOut {
        reason: Some("billing plan selection is required.".to_owned()),
    }));
    assert_eq!(state(&sheet), "billing plan selection is required.");
    assert!(sheet.can_run_again());

    sheet.phase = Phase::Done(Some(AgentStatus::signed_out()));
    assert!(state(&sheet).contains("still reads as signed out"));
    assert!(sheet.can_run_again());
}
