//! Self-hosted Org Shed CLI (`sikemux shed enroll|run|drain|status|doctor`).
//!
//! Runs strictly inside customer-managed infrastructure (VPC / on-prem / workstation server)
//! with zero managed cloud hosting or billing dependencies.

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use sikemux_client::client::CoreClient;
use sikemux_core::client::{probe, ProbeError};
use sikemux_core::server::host_mode::ShedEnrollmentConfig;
use sikemux_core::server::hosts::lease::LeaseStore;
use sikemux_core::server::triggers::dedupe::DedupeStore;
use sikemux_process::clock::epoch_ms;
use sikemux_wire::protocol::ask;

const DEFAULT_HEALTH_BIND: &str = "127.0.0.1:9191";
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const DRAIN_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn shed(args: &[String]) -> Result<i32, String> {
    let Some((subcommand, rest)) = args.split_first() else {
        return Err(
            "usage: sikemux shed <enroll|run|drain|status|doctor> [options] (try `sikemux help shed`)"
                .into(),
        );
    };
    match subcommand.as_str() {
        "enroll" => enroll(rest),
        "run" => run(rest),
        "drain" => drain(rest),
        "status" => status(rest),
        "doctor" => doctor(rest),
        other => Err(format!(
            "unknown shed subcommand {other:?}; expected enroll, run, drain, status, or doctor"
        )),
    }
}

fn default_shed_data_dir() -> Result<PathBuf, String> {
    if let Some(dir) = env::var_os("SIKEMUX_SHED_DATA_DIR") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    if let Some(base) = sikemux_process::paths::data_dir() {
        return Ok(base.join("sikemux-shed"));
    }
    sikemux_process::paths::home()
        .map(|home| home.join(".sikemux-shed"))
        .ok_or_else(|| "cannot resolve shed data directory; pass --data-dir PATH".into())
}

fn default_shed_socket(data_dir: &Path) -> PathBuf {
    data_dir.join("shed.sock")
}

fn next_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn enroll(args: &[String]) -> Result<i32, String> {
    let mut org_id: Option<String> = None;
    let mut org_name: Option<String> = None;
    let mut shed_name: Option<String> = None;
    let mut api_url: Option<String> = None;
    let mut health_bind: Option<String> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut as_json = false;

    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--org-id" => org_id = Some(next_flag_value(args, &mut idx, "--org-id")?),
            "--org-name" => org_name = Some(next_flag_value(args, &mut idx, "--org-name")?),
            "--name" => shed_name = Some(next_flag_value(args, &mut idx, "--name")?),
            "--api-url" => api_url = Some(next_flag_value(args, &mut idx, "--api-url")?),
            "--health-bind" => {
                health_bind = Some(next_flag_value(args, &mut idx, "--health-bind")?);
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_flag_value(
                    args,
                    &mut idx,
                    "--data-dir",
                )?));
            }
            "--json" => as_json = true,
            other => return Err(format!("unknown option for shed enroll: {other}")),
        }
        idx += 1;
    }

    let org_id = org_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "shed enroll requires --org-id <ORG_ID>".to_string())?;
    let data_dir = match data_dir {
        Some(dir) => dir,
        None => default_shed_data_dir()?,
    };
    let existing = ShedEnrollmentConfig::load(&data_dir);
    let shed_id = existing
        .as_ref()
        .map(|cfg| cfg.shed_id.clone())
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| format!("shed-{}", uuid::Uuid::new_v4()));
    let resolved_name = shed_name
        .filter(|value| !value.trim().is_empty())
        .or_else(|| existing.as_ref().map(|cfg| cfg.shed_name.clone()))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "org-shed".to_string());
    let resolved_org_name = org_name
        .filter(|value| !value.trim().is_empty())
        .or_else(|| existing.as_ref().map(|cfg| cfg.org_name.clone()))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| org_id.clone());
    let resolved_health = health_bind
        .filter(|value| !value.trim().is_empty())
        .or_else(|| existing.as_ref().and_then(|cfg| cfg.health_bind.clone()))
        .or_else(|| Some(DEFAULT_HEALTH_BIND.to_string()));
    let resolved_api = api_url
        .filter(|value| !value.trim().is_empty())
        .or_else(|| existing.as_ref().and_then(|cfg| cfg.api_url.clone()));

    let config = ShedEnrollmentConfig {
        shed_id,
        org_id,
        org_name: resolved_org_name,
        shed_name: resolved_name,
        api_url: resolved_api,
        health_bind: resolved_health,
        enrolled_at: epoch_ms(),
        policy_version: existing.as_ref().and_then(|cfg| cfg.policy_version),
    };
    let saved_path = config.save(&data_dir)?;
    // Initialize durable SQLite WAL stores up front so volume permissions are verified on enroll.
    let _leases = LeaseStore::new(Some(&data_dir));
    let _dedupe = DedupeStore::new(Some(&data_dir));

    if as_json {
        sikemux_hostkit::outln!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "enrolled": true,
                "configPath": saved_path,
                "dataDir": data_dir,
                "config": config,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        sikemux_hostkit::outln!("Enrolled self-hosted Org Shed {}", config.shed_id);
        sikemux_hostkit::outln!("  org:         {} ({})", config.org_name, config.org_id);
        sikemux_hostkit::outln!("  data dir:    {}", data_dir.display());
        sikemux_hostkit::outln!("  config:      {}", saved_path.display());
        if let Some(bind) = &config.health_bind {
            sikemux_hostkit::outln!("  health bind: http://{bind} (/healthz, /readyz)");
        }
    }
    Ok(0)
}

fn run(args: &[String]) -> Result<i32, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut cli_endpoint: Option<PathBuf> = None;
    let mut org_id: Option<String> = None;
    let mut health_bind: Option<String> = None;

    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_flag_value(
                    args,
                    &mut idx,
                    "--data-dir",
                )?));
            }
            "--socket" => {
                socket = Some(PathBuf::from(next_flag_value(args, &mut idx, "--socket")?));
            }
            "--cli-endpoint" => {
                cli_endpoint = Some(PathBuf::from(next_flag_value(
                    args,
                    &mut idx,
                    "--cli-endpoint",
                )?));
            }
            "--org-id" => org_id = Some(next_flag_value(args, &mut idx, "--org-id")?),
            "--health-bind" => {
                health_bind = Some(next_flag_value(args, &mut idx, "--health-bind")?);
            }
            other => return Err(format!("unknown option for shed run: {other}")),
        }
        idx += 1;
    }

    let data_dir = match data_dir {
        Some(dir) => dir,
        None => default_shed_data_dir()?,
    };
    let enrolled = ShedEnrollmentConfig::load(&data_dir);
    let resolved_org = org_id
        .filter(|value| !value.trim().is_empty())
        .or_else(|| enrolled.as_ref().map(|cfg| cfg.org_id.clone()))
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "no Org Shed enrollment found in {}; run `sikemux shed enroll --org-id <ORG_ID>` first",
                data_dir.display()
            )
        })?;
    let resolved_socket = socket.unwrap_or_else(|| default_shed_socket(&data_dir));
    let resolved_health = health_bind
        .filter(|value| !value.trim().is_empty())
        .or_else(|| enrolled.as_ref().and_then(|cfg| cfg.health_bind.clone()))
        .unwrap_or_else(|| DEFAULT_HEALTH_BIND.to_string());

    let mut core_args = vec![
        "--mode".to_string(),
        "org-shed".to_string(),
        "--no-idle-exit".to_string(),
        "--data-dir".to_string(),
        data_dir.to_string_lossy().into_owned(),
        "--socket".to_string(),
        resolved_socket.to_string_lossy().into_owned(),
        "--org-id".to_string(),
        resolved_org,
        "--health-bind".to_string(),
        resolved_health,
    ];
    if let Some(endpoint) = cli_endpoint {
        core_args.push("--cli-endpoint".to_string());
        core_args.push(endpoint.to_string_lossy().into_owned());
    }

    let plugins = crate::provide_to_core(&data_dir);
    Ok(sikemux_core::server::main(
        core_args.into_iter(),
        crate::build_identity(),
        plugins,
    ))
}

fn drain(args: &[String]) -> Result<i32, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut as_json = false;

    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_flag_value(
                    args,
                    &mut idx,
                    "--data-dir",
                )?));
            }
            "--socket" => {
                socket = Some(PathBuf::from(next_flag_value(args, &mut idx, "--socket")?));
            }
            "--json" => as_json = true,
            other => return Err(format!("unknown option for shed drain: {other}")),
        }
        idx += 1;
    }

    let data_dir = match data_dir {
        Some(dir) => dir,
        None => default_shed_data_dir()?,
    };
    let resolved_socket = socket.unwrap_or_else(|| default_shed_socket(&data_dir));
    let enrolled = ShedEnrollmentConfig::load(&data_dir);

    let mut signaled_core = false;
    match probe(&resolved_socket, PROBE_TIMEOUT) {
        Ok(_hello) => {
            let rt = crate::headless::runtime()?;
            let result = rt.block_on(async {
                tokio::time::timeout(DRAIN_SHUTDOWN_TIMEOUT, async {
                    let (client, _events) = CoreClient::connect(&resolved_socket).await?;
                    client.ask(ask::Shutdown { stop_all: true }).await
                })
                .await
            });
            match result {
                Ok(Ok(())) => signaled_core = true,
                Ok(Err(error)) => return Err(format!("shed drain shutdown failed: {error}")),
                Err(_) => return Err("shed drain timed out waiting for core shutdown".into()),
            }
        }
        Err(ProbeError::NotRunning(_)) => {}
        Err(other) => return Err(format!("shed probe failed: {other:?}")),
    }

    let released_offline = enrolled
        .as_ref()
        .map(|cfg| {
            let leases = LeaseStore::new(Some(&data_dir));
            leases.release_all_for_host(&cfg.shed_id, epoch_ms())
        })
        .unwrap_or(0);

    if as_json {
        sikemux_hostkit::outln!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "drained": true,
                "signaledCore": signaled_core,
                "releasedOfflineLeases": released_offline,
                "dataDir": data_dir,
            }))
            .map_err(|error| error.to_string())?
        );
    } else if signaled_core {
        sikemux_hostkit::outln!("Drained running Org Shed cleanly.");
    } else {
        sikemux_hostkit::outln!(
            "Org Shed is not running; released {released_offline} persisted lease(s) in {}.",
            data_dir.display()
        );
    }
    Ok(0)
}

fn status(args: &[String]) -> Result<i32, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut as_json = false;

    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_flag_value(
                    args,
                    &mut idx,
                    "--data-dir",
                )?));
            }
            "--socket" => {
                socket = Some(PathBuf::from(next_flag_value(args, &mut idx, "--socket")?));
            }
            "--json" => as_json = true,
            other => return Err(format!("unknown option for shed status: {other}")),
        }
        idx += 1;
    }

    let data_dir = match data_dir {
        Some(dir) => dir,
        None => default_shed_data_dir()?,
    };
    let resolved_socket = socket.unwrap_or_else(|| default_shed_socket(&data_dir));
    let enrolled = ShedEnrollmentConfig::load(&data_dir);
    let running_pid = probe(&resolved_socket, PROBE_TIMEOUT)
        .ok()
        .map(|hello| hello.pid);
    let leases = LeaseStore::new(Some(&data_dir)).list();

    if as_json {
        sikemux_hostkit::outln!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "mode": "org-shed",
                "dataDir": data_dir,
                "socket": resolved_socket,
                "running": running_pid.is_some(),
                "pid": running_pid,
                "enrollment": enrolled,
                "leases": leases,
            }))
            .map_err(|error| error.to_string())?
        );
        return Ok(0);
    }

    match &enrolled {
        Some(cfg) => {
            sikemux_hostkit::outln!("Org Shed: {} ({})", cfg.shed_name, cfg.shed_id);
            sikemux_hostkit::outln!("  org:         {} ({})", cfg.org_name, cfg.org_id);
            if let Some(bind) = &cfg.health_bind {
                sikemux_hostkit::outln!("  health bind: http://{bind}");
            }
        }
        None => {
            sikemux_hostkit::outln!("Org Shed: not enrolled in {}", data_dir.display());
        }
    }
    match running_pid {
        Some(pid) => sikemux_hostkit::outln!("  process:     running (pid {pid})"),
        None => sikemux_hostkit::outln!("  process:     stopped"),
    }
    sikemux_hostkit::outln!("  leases:      {}", leases.len());
    let now = epoch_ms();
    for lease in &leases {
        let state = if lease.is_active(now) {
            "active"
        } else {
            "expired"
        };
        sikemux_hostkit::outln!(
            "    - {} (policy={:?}, holder={}, epoch={}, state={state})",
            lease.project_identity,
            lease.policy,
            lease.holder_host,
            lease.lease_epoch
        );
    }
    Ok(0)
}

fn doctor(args: &[String]) -> Result<i32, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut as_json = false;

    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_flag_value(
                    args,
                    &mut idx,
                    "--data-dir",
                )?));
            }
            "--json" => as_json = true,
            other => return Err(format!("unknown option for shed doctor: {other}")),
        }
        idx += 1;
    }

    let data_dir = match data_dir {
        Some(dir) => dir,
        None => default_shed_data_dir()?,
    };
    let enrolled = ShedEnrollmentConfig::load(&data_dir);
    let enrolled_ok = enrolled
        .as_ref()
        .is_some_and(|cfg| !cfg.org_id.trim().is_empty() && !cfg.shed_id.trim().is_empty());

    let writable_ok = std::fs::create_dir_all(data_dir.join("state"))
        .and_then(|()| {
            let probe_file = data_dir.join("state").join(".shed-doctor-probe");
            std::fs::write(&probe_file, b"ok")?;
            let _ = std::fs::remove_file(&probe_file);
            Ok(())
        })
        .is_ok();

    let lease_store = LeaseStore::new(Some(&data_dir));
    let leases_db_ok = data_dir.join("state").join("leases.sqlite").exists();
    let lease_count = lease_store.list().len();

    let dedupe_store = DedupeStore::new(Some(&data_dir));
    let dedupe_db_ok = data_dir
        .join("state")
        .join("triggers")
        .join("dedupe.sqlite")
        .exists();
    let _ = dedupe_store.export_recent("__doctor__", epoch_ms(), 1);

    let healthy = enrolled_ok && writable_ok && leases_db_ok && dedupe_db_ok;
    if as_json {
        sikemux_hostkit::outln!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "healthy": healthy,
                "dataDir": data_dir,
                "checks": {
                    "enrolled": enrolled_ok,
                    "stateDirWritable": writable_ok,
                    "leasesSqliteWal": leases_db_ok,
                    "dedupeSqliteWal": dedupe_db_ok,
                },
                "leaseCount": lease_count,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        sikemux_hostkit::outln!(
            "Self-hosted Org Shed doctor ({}): {}",
            data_dir.display(),
            if healthy { "OK" } else { "FAILED" }
        );
        sikemux_hostkit::outln!("  [{}] shed.json enrollment", mark(enrolled_ok));
        sikemux_hostkit::outln!("  [{}] state/ directory writable", mark(writable_ok));
        sikemux_hostkit::outln!(
            "  [{}] state/leases.sqlite WAL ready ({lease_count} leases)",
            mark(leases_db_ok)
        );
        sikemux_hostkit::outln!(
            "  [{}] state/triggers/dedupe.sqlite WAL ready",
            mark(dedupe_db_ok)
        );
    }

    Ok(if healthy { 0 } else { 1 })
}

fn mark(ok: bool) -> &'static str {
    if ok {
        "ok"
    } else {
        "FAIL"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enroll_doctor_status_and_drain_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().into_owned();

        // Doctor fails before enrollment.
        assert_eq!(
            doctor(&["--data-dir".into(), data_dir.clone(), "--json".into()]).unwrap(),
            1
        );

        // Enroll writes shed.json and initializes WAL databases.
        assert_eq!(
            enroll(&[
                "--org-id".into(),
                "org-acme".into(),
                "--org-name".into(),
                "Acme Corp".into(),
                "--name".into(),
                "vpc-shed-1".into(),
                "--data-dir".into(),
                data_dir.clone(),
                "--json".into(),
            ])
            .unwrap(),
            0
        );

        let loaded = ShedEnrollmentConfig::load(dir.path()).expect("shed.json persisted");
        assert_eq!(loaded.org_id, "org-acme");
        assert_eq!(loaded.org_name, "Acme Corp");
        assert_eq!(loaded.shed_name, "vpc-shed-1");
        assert!(loaded.shed_id.starts_with("shed-"));

        // Doctor succeeds after enrollment.
        assert_eq!(
            doctor(&["--data-dir".into(), data_dir.clone(), "--json".into()]).unwrap(),
            0
        );

        // Acquire a lease for this shed and verify offline drain releases it cleanly.
        let store = LeaseStore::new(Some(dir.path()));
        let now = epoch_ms();
        let acquired = store
            .acquire(
                "proj-ops",
                sikemux_view::workspace::HomePolicy::ShedPinned,
                &loaded.shed_id,
                &loaded.shed_name,
                true,
                now,
            )
            .unwrap();
        assert_eq!(acquired.holder_host, loaded.shed_id);
        assert!(acquired.is_active(now));

        assert_eq!(
            status(&["--data-dir".into(), data_dir.clone(), "--json".into()]).unwrap(),
            0
        );
        assert_eq!(
            drain(&["--data-dir".into(), data_dir, "--json".into()]).unwrap(),
            0
        );

        let after_drain = store.get("proj-ops").unwrap();
        assert!(!after_drain.is_active(epoch_ms()));
        assert_eq!(after_drain.lease_epoch, acquired.lease_epoch);
    }
}
