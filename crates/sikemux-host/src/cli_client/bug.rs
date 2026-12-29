//! `sikemux bug`: inspect pre-scrubbed diagnostics or manage pending bug reports on the local core.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::command_help;

pub(super) fn bug(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("bug").unwrap_or_default());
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
        "diagnose" => {
            let previous_log = args.iter().any(|arg| arg == "--previous");
            let answer = core
                .call("bugReportDiagnose", json!({ "previousLog": previous_log }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "pending" => {
            let answer = core
                .call("bugReportsPending", json!({}))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "submit" => {
            let params = parse_submit_args(args)?;
            let answer = core
                .call("bugReportSubmit", params)
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "cancel" => {
            let Some(approval_id) = args.first().filter(|a| !a.starts_with("--")) else {
                return Err("bug cancel needs an approval id; see `sikemux help bug`".to_owned());
            };
            let reason = flag_value(args, "--reason");
            let _ = core
                .call(
                    "bugReportCancel",
                    json!({ "approvalId": approval_id, "reason": reason }),
                )
                .await
                .map_err(|error| error.to_string())?;
            sikemux_hostkit::outln!(
                "{}",
                json!({ "status": "cancelled", "approvalId": approval_id })
            );
            Ok(0)
        }
        other => Err(format!(
            "bug has no '{other}' subcommand; use diagnose, pending, submit, or cancel"
        )),
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find_map(|pair| match pair {
        [key, val] if key == flag => Some(val.clone()),
        _ => None,
    })
}

fn parse_submit_args(args: &[String]) -> Result<Value, String> {
    let mut map = serde_json::Map::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--approval" | "--id" => {
                let id = iter.next().ok_or("--approval needs an id")?.clone();
                map.insert("approvalId".into(), json!(id));
            }
            "--title" => {
                let title = iter.next().ok_or("--title needs a value")?.clone();
                map.insert("title".into(), json!(title));
            }
            "--body" => {
                let body = iter.next().ok_or("--body needs a value")?.clone();
                map.insert("body".into(), json!(body));
            }
            "--area" => {
                let area = iter.next().ok_or("--area needs a value")?.clone();
                map.insert("area".into(), json!(area));
            }
            "--no-diagnostics" => {
                map.insert("includeDiagnostics".into(), json!(false));
            }
            "--credit" => {
                let handle = iter.next().ok_or("--credit needs a GitHub handle")?.clone();
                map.insert("creditGithubHandle".into(), json!(handle));
            }
            other => return Err(format!("bug submit takes no {other}")),
        }
    }
    let has_approval = map.contains_key("approvalId");
    let has_direct = map.contains_key("title") && map.contains_key("body");
    if !has_approval && !has_direct {
        return Err(
            "bug submit needs --approval <id> or both --title and --body; see `sikemux help bug`"
                .to_owned(),
        );
    }
    Ok(Value::Object(map))
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = sikemux_base::json::to_string_pretty(value).map_err(|error| error.to_string())?;
    sikemux_hostkit::outln!("{text}");
    Ok(())
}
