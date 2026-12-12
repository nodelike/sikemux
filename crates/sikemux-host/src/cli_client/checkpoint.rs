//! `sikemux checkpoint`: list and restore turn-level workspace checkpoints on the local core.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::command_help;

pub(super) fn checkpoint(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        print!("{}", command_help("checkpoint").unwrap_or_default());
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
        "list" => {
            let mut params = serde_json::Map::new();
            if let Some(project) = flag_value(args, "--project") {
                params.insert("project".into(), json!(project));
            }
            if let Some(agent_id) = flag_value(args, "--agent") {
                params.insert("agentId".into(), json!(agent_id));
            }
            if let Some(limit) =
                flag_value(args, "--limit").and_then(|value| value.parse::<usize>().ok())
            {
                params.insert("limit".into(), json!(limit));
            }
            let answer = core
                .call("checkpointList", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "restore" => {
            let Some(checkpoint_id) = args.first().filter(|arg| !arg.starts_with("--")) else {
                return Err(
                    "checkpoint restore needs a checkpoint id; see `sikemux help checkpoint`"
                        .to_owned(),
                );
            };
            let mut params = serde_json::Map::new();
            params.insert("checkpointId".into(), json!(checkpoint_id));
            if let Some(project) = flag_value(args, "--project") {
                params.insert("project".into(), json!(project));
            }
            let paths = multi_flag_values(args, "--path");
            if !paths.is_empty() {
                params.insert("paths".into(), json!(paths));
            }
            let answer = core
                .call("checkpointRestore", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "checkpoint has no '{other}' subcommand; use list or restore"
        )),
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find_map(|pair| match pair {
        [key, val] if key == flag => Some(val.clone()),
        _ => None,
    })
}

fn multi_flag_values(args: &[String], flag: &str) -> Vec<String> {
    args.windows(2)
        .filter_map(|pair| match pair {
            [key, val] if key == flag => Some(val.clone()),
            _ => None,
        })
        .collect()
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    println!("{text}");
    Ok(())
}
