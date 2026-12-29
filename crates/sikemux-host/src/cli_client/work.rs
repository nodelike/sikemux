//! `sikemux work`: inspect and steer Standing and Finite Work on the local core.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::{command_help, current_project};

pub(super) fn work(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("work").unwrap_or_default());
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

    let project = match flag_value(args, "--project") {
        Some(project) => project,
        None => current_project()?,
    };

    match sub {
        "runs" => {
            let work_id = positional_u64(args, 0, "work runs needs a numeric WORK_ID")?;
            let limit = flag_usize(args, "--limit")?;
            let before = flag_value(args, "--before");
            let filter = flag_value(args, "--filter");
            let answer = core
                .call(
                    "workRuns",
                    json!({
                        "project": project,
                        "workId": work_id,
                        "limit": limit,
                        "before": before,
                        "filter": filter,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "pause" | "resume" => {
            let work_id =
                positional_u64(args, 0, "work pause/resume needs a numeric WORK_ID")?;
            let reason = flag_value(args, "--reason");
            let answer = core
                .call(
                    "workSetPaused",
                    json!({
                        "project": project,
                        "workId": work_id,
                        "paused": sub == "pause",
                        "reason": reason,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "run-now" => {
            let work_id = positional_u64(args, 0, "work run-now needs a numeric WORK_ID")?;
            let prompt = flag_value(args, "--prompt");
            let answer = core
                .call(
                    "workRunNow",
                    json!({
                        "project": project,
                        "workId": work_id,
                        "prompt": prompt,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "promote" => {
            let work_id =
                positional_u64(args, 0, "work promote needs WORK_ID and RUN_ID")?;
            let run_id = positional_str(args, 1)
                .ok_or_else(|| "work promote needs WORK_ID and RUN_ID".to_owned())?;
            let title = flag_value(args, "--title");
            let details = flag_value(args, "--details");
            let answer = core
                .call(
                    "workPromoteRun",
                    json!({
                        "project": project,
                        "workId": work_id,
                        "runId": run_id,
                        "title": title,
                        "details": details,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "lifecycle" => {
            let work_id = positional_u64(
                args,
                0,
                "work lifecycle needs WORK_ID and finite|standing",
            )?;
            let lifecycle = positional_str(args, 1)
                .ok_or_else(|| "work lifecycle needs WORK_ID and finite|standing".to_owned())?;
            if lifecycle != "finite" && lifecycle != "standing" {
                return Err(format!(
                    "lifecycle must be 'finite' or 'standing', not '{lifecycle}'"
                ));
            }
            let reason = flag_value(args, "--reason");
            let answer = core
                .call(
                    "workSetLifecycle",
                    json!({
                        "project": project,
                        "workId": work_id,
                        "lifecycle": lifecycle,
                        "reason": reason,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "work has no '{other}' subcommand; use runs, pause, resume, run-now, promote, or lifecycle"
        )),
    }
}

const VALUE_FLAGS: &[&str] = &[
    "--project",
    "--limit",
    "--before",
    "--filter",
    "--reason",
    "--prompt",
    "--title",
    "--details",
];

fn positional_str(args: &[String], index: usize) -> Option<String> {
    let mut seen = 0usize;
    let mut skip_next = false;
    let mut after_double_dash = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if !after_double_dash {
            if arg == "--" {
                after_double_dash = true;
                continue;
            }
            if arg.starts_with("--") {
                if !arg.contains('=') && VALUE_FLAGS.contains(&arg.as_str()) {
                    skip_next = true;
                }
                continue;
            }
        }
        if seen == index {
            return Some(arg.clone());
        }
        seen += 1;
    }
    None
}

fn positional_u64(args: &[String], index: usize, missing: &str) -> Result<u64, String> {
    let raw = positional_str(args, index).ok_or_else(|| missing.to_owned())?;
    raw.parse::<u64>()
        .map_err(|_| format!("WORK_ID must be a positive integer, not '{raw}'"))
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let eq_prefix = format!("{flag}=");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(val) = arg.strip_prefix(&eq_prefix) {
            return Some(val.to_owned());
        }
    }
    None
}

fn flag_usize(args: &[String], flag: &str) -> Result<Option<usize>, String> {
    flag_value(args, flag)
        .map(|val| {
            val.parse::<usize>()
                .map_err(|_| format!("{flag} must be a non-negative integer"))
        })
        .transpose()
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = sikemux_base::json::to_string_pretty(value).map_err(|error| error.to_string())?;
    sikemux_hostkit::outln!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_and_positional_parsing_handles_equals_boolean_flags_and_double_dash() {
        let args: Vec<String> = [
            "--project=/tmp/demo",
            "--verbose",
            "42",
            "--reason",
            "maintenance",
            "--",
            "run-1",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(flag_value(&args, "--project").as_deref(), Some("/tmp/demo"));
        assert_eq!(
            flag_value(&args, "--reason").as_deref(),
            Some("maintenance")
        );
        assert_eq!(positional_str(&args, 0).as_deref(), Some("42"));
        assert_eq!(positional_str(&args, 1).as_deref(), Some("run-1"));
    }
}
