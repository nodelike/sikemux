//! `sikemux a2a`: inspect and control same-org bounded agent-to-agent threads and trust.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::command_help;

pub(super) fn a2a(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("a2a").unwrap_or_default());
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
        "threads" => {
            let mut params = serde_json::Map::new();
            if let Some(project) = flag_value(args, "--project") {
                params.insert("project".into(), json!(project));
            }
            if let Some(org_id) = flag_value(args, "--org") {
                params.insert("orgId".into(), json!(org_id));
            }
            if args.iter().any(|arg| arg == "--include-closed") {
                params.insert("includeClosed".into(), json!(true));
            }
            let answer = core
                .call("a2aThreads", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "feed" => {
            let mut positional = Vec::new();
            let mut before: Option<u64> = None;
            let mut turns: Option<usize> = None;
            let mut iter = args.iter();
            while let Some(arg) = iter.next() {
                if arg == "--before" {
                    let raw = iter.next().ok_or("--before needs an integer cursor")?;
                    before = Some(raw.parse::<u64>().map_err(|_| "--before must be a number")?);
                } else if arg == "--turns" {
                    let raw = iter.next().ok_or("--turns needs an integer count")?;
                    turns = Some(raw.parse::<usize>().map_err(|_| "--turns must be a number")?);
                } else if arg.starts_with("--") {
                    return Err(format!("a2a feed takes no {arg}"));
                } else {
                    positional.push(arg.as_str());
                }
            }
            let [thread_id] = positional.as_slice() else {
                return Err(
                    "a2a feed needs <thread_id> [--before CURSOR] [--turns N]; see `sikemux help a2a`"
                        .to_owned(),
                );
            };
            let mut params = serde_json::Map::new();
            params.insert("threadId".into(), json!(thread_id));
            if let Some(before) = before {
                params.insert("before".into(), json!(before));
            }
            if let Some(turns) = turns {
                params.insert("turns".into(), json!(turns));
            }
            let answer = core
                .call("a2aThreadFeed", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "reply" => {
            let positional: Vec<&str> = args
                .iter()
                .map(String::as_str)
                .filter(|arg| !arg.starts_with("--"))
                .collect();
            let Some((thread_id, text_parts)) = positional.split_first() else {
                return Err(
                    "a2a reply needs <thread_id> <text...>; see `sikemux help a2a`".to_owned(),
                );
            };
            let text = text_parts.join(" ");
            if text.trim().is_empty() {
                return Err(
                    "a2a reply needs <thread_id> <text...>; see `sikemux help a2a`".to_owned(),
                );
            }
            let answer = core
                .call(
                    "a2aThreadReply",
                    json!({ "threadId": thread_id, "text": text }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "stop" => {
            let positional: Vec<&str> = args
                .iter()
                .map(String::as_str)
                .filter(|arg| !arg.starts_with("--"))
                .collect();
            let [thread_id] = positional.as_slice() else {
                return Err("a2a stop needs <thread_id>; see `sikemux help a2a`".to_owned());
            };
            let answer = core
                .call("a2aThreadStop", json!({ "threadId": thread_id }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "control" => {
            let positional: Vec<&str> = args
                .iter()
                .map(String::as_str)
                .filter(|arg| !arg.starts_with("--"))
                .collect();
            let [thread_id, action] = positional.as_slice() else {
                return Err(
                    "a2a control needs <thread_id> <pause|resume|close|escalate>; see `sikemux help a2a`"
                        .to_owned(),
                );
            };
            let normalized = match action.to_ascii_lowercase().as_str() {
                "pause" => "pause",
                "resume" => "resume",
                "close" => "close",
                "escalate" => "escalate",
                other => {
                    return Err(format!(
                        "invalid action '{other}'; use pause, resume, close, or escalate"
                    ));
                }
            };
            let answer = core
                .call(
                    "a2aThreadControl",
                    json!({ "threadId": thread_id, "action": normalized }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "trust" => {
            let mut params = serde_json::Map::new();
            if let Some(org_id) = flag_value(args, "--org") {
                params.insert("orgId".into(), json!(org_id));
            }
            let answer = core
                .call("a2aTrustList", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "set-trust" => {
            let mut positional = Vec::new();
            let mut name: Option<String> = None;
            let mut iter = args.iter();
            while let Some(arg) = iter.next() {
                if arg == "--name" {
                    name = Some(iter.next().ok_or("--name needs a value")?.clone());
                } else if arg.starts_with("--") {
                    return Err(format!("a2a set-trust takes no {arg}"));
                } else {
                    positional.push(arg.as_str());
                }
            }
            let [org_id, member, posture_raw] = positional.as_slice() else {
                return Err(
                    "a2a set-trust needs <org_id> <member> <pending|pull_only|direct_chief|direct_worker|paused|revoked>"
                        .to_owned(),
                );
            };
            let posture = match posture_raw.to_ascii_lowercase().as_str() {
                "pending" => json!({ "status": "pending" }),
                "pull_only" | "pull-only" => json!({ "status": "allowed", "level": "pull_only" }),
                "direct_chief" | "direct-chief" => {
                    json!({ "status": "allowed", "level": "direct_chief" })
                }
                "direct_worker" | "direct-worker" => {
                    json!({ "status": "allowed", "level": "direct_worker" })
                }
                "paused" => json!({ "status": "paused" }),
                "revoked" => json!({ "status": "revoked" }),
                other => {
                    return Err(format!(
                        "invalid posture '{other}'; use pending, pull_only, direct_chief, direct_worker, paused, or revoked"
                    ));
                }
            };
            let mut params = serde_json::Map::new();
            params.insert("orgId".into(), json!(org_id));
            params.insert("member".into(), json!(member));
            if let Some(name) = name {
                params.insert("name".into(), json!(name));
            }
            params.insert("posture".into(), posture);
            let answer = core
                .call("setTeammateA2ATrust", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "a2a has no '{other}' subcommand; use threads, feed, reply, stop, control, trust, or set-trust"
        )),
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find_map(|pair| match pair {
        [key, val] if key == flag => Some(val.clone()),
        _ => None,
    })
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = sikemux_base::json::to_string_pretty(value).map_err(|error| error.to_string())?;
    sikemux_hostkit::outln!("{text}");
    Ok(())
}
