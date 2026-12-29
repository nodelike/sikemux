//! `sikemux safety`: inspect swarm governor & burn rate, freeze/unfreeze all agents, or manage
//! queued spawns and spend limits on the local core.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::command_help;

pub(super) fn safety(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("safety").unwrap_or_default());
        return Ok(0);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(run_async(sub, rest))
}

async fn run_async(sub: &str, args: &[String]) -> Result<i32, String> {
    let socket = sikemux_core::default_socket_path()
        .ok_or_else(|| "home directory is unavailable".to_owned())?;
    let (core, _events) = CoreClient::connect(&socket)
        .await
        .map_err(|error| format!("could not reach the Sikemux core: {error}"))?;

    match sub {
        "status" => {
            let answer = core
                .call("swarmSafety", json!({}))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "freeze" => {
            let include_hosts = !args.iter().any(|arg| arg == "--local-only");
            let cancel_queued = !args.iter().any(|arg| arg == "--keep-queued");
            let detail = flag_value(args, "--reason");
            let answer = core
                .call(
                    "freezeAll",
                    json!({
                        "includeHosts": include_hosts,
                        "cancelQueued": cancel_queued,
                        "detail": detail,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "unfreeze" | "resume" => {
            let include_hosts = !args.iter().any(|arg| arg == "--local-only");
            let reset_spend_breaker = args.iter().any(|arg| arg == "--reset-spend");
            let raise_spend_limit_usd = flag_f64(args, "--raise-limit")?;
            let answer = core
                .call(
                    "unfreezeAll",
                    json!({
                        "includeHosts": include_hosts,
                        "resetSpendBreaker": reset_spend_breaker,
                        "raiseSpendLimitUsd": raise_spend_limit_usd,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "config" => {
            let max_workers = flag_u32(args, "--max-workers")?;
            let spend_warn_usd = flag_f64(args, "--warn")?;
            let spend_limit_usd = flag_f64(args, "--limit")?;
            if max_workers.is_none() && spend_warn_usd.is_none() && spend_limit_usd.is_none() {
                return Err(
                    "safety config needs at least one of --max-workers, --warn, or --limit"
                        .to_owned(),
                );
            }
            let answer = core
                .call(
                    "setSwarmSafetyConfig",
                    json!({
                        "maxWorkers": max_workers,
                        "spendWarnUsd": spend_warn_usd,
                        "spendLimitUsd": spend_limit_usd,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "force" => {
            let Some(id) = args.first().filter(|a| !a.starts_with("--")) else {
                return Err("safety force needs a queued spawn id".to_owned());
            };
            let answer = core
                .call("forceQueuedSpawn", json!({ "id": id }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "cancel" => {
            let Some(id) = args.first().filter(|a| !a.starts_with("--")) else {
                return Err("safety cancel needs a queued spawn id".to_owned());
            };
            let answer = core
                .call("cancelQueuedSpawn", json!({ "id": id }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "safety has no '{other}' subcommand; use status, freeze, unfreeze, config, force, or cancel"
        )),
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find_map(|pair| match pair {
        [key, val] if key == flag => Some(val.clone()),
        _ => None,
    })
}

fn flag_u32(args: &[String], flag: &str) -> Result<Option<u32>, String> {
    flag_value(args, flag)
        .map(|val| {
            val.parse::<u32>()
                .map_err(|_| format!("{flag} must be a non-negative integer"))
        })
        .transpose()
}

fn flag_f64(args: &[String], flag: &str) -> Result<Option<f64>, String> {
    flag_value(args, flag)
        .map(|val| {
            val.parse::<f64>()
                .map_err(|_| format!("{flag} must be a number in USD"))
        })
        .transpose()
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = sikemux_base::json::to_string_pretty(value).map_err(|error| error.to_string())?;
    sikemux_hostkit::outln!("{text}");
    Ok(())
}
