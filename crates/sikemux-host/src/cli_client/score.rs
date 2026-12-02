use std::env;
use std::path::{Path, PathBuf};

use serde_json::json;
use sikemux_client::client::CoreClient;

use super::*;

const MAX_OUTPUT_CHARS: usize = 1800;

struct RecordOptions {
    goal_id: Option<u64>,
    metric: Option<String>,
    value: Option<f64>,
    cmd: Option<String>,
    topic: Option<String>,
    project: Option<String>,
    json: bool,
}

fn parse_record(args: &[String]) -> Result<RecordOptions, String> {
    let mut parsed = RecordOptions {
        goal_id: None,
        metric: None,
        value: None,
        cmd: None,
        topic: None,
        project: None,
        json: false,
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--goal" => {
                let raw = iter.next().ok_or("--goal needs a task/goal number")?;
                let id = raw
                    .trim()
                    .trim_start_matches('#')
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --goal number: {raw}"))?;
                if id == 0 {
                    return Err("--goal must be a positive integer".into());
                }
                parsed.goal_id = Some(id);
            }
            "--metric" => {
                let name = iter.next().ok_or("--metric needs a name")?;
                parsed.metric = Some(name.clone());
            }
            "--value" => {
                let raw = iter.next().ok_or("--value needs a number")?;
                let value = raw
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --value number: {raw}"))?;
                if !value.is_finite() {
                    return Err("--value must be a finite number".into());
                }
                parsed.value = Some(value);
            }
            "--cmd" => {
                let cmd = iter.next().ok_or("--cmd needs a verifier command")?;
                parsed.cmd = Some(cmd.clone());
            }
            "--topic" => {
                let topic = iter.next().ok_or("--topic needs a room topic")?;
                parsed.topic = Some(topic.clone());
            }
            "--project" => {
                let project = iter.next().ok_or("--project needs a folder path")?;
                parsed.project = Some(project.clone());
            }
            "--json" => parsed.json = true,
            flag => return Err(format!("score record takes no {flag}")),
        }
    }
    Ok(parsed)
}

fn run_verifier(cmd: &str) -> Result<(i32, String), String> {
    #[cfg(unix)]
    let output = sikemux_process::user_environment::command("sh")
        .arg("-c")
        .arg(cmd)
        .output()
        .map_err(|error| format!("could not run verifier command: {error}"))?;
    #[cfg(windows)]
    let output = sikemux_process::user_environment::command("cmd")
        .arg("/C")
        .arg(cmd)
        .output()
        .map_err(|error| format!("could not run verifier command: {error}"))?;

    let code = output.status.code().unwrap_or(1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut combined = String::new();
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stderr.trim());
    }
    let summary = clip_tail(&combined, MAX_OUTPUT_CHARS);
    Ok((code, summary))
}

fn clip_tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(4);
    let tail: String = text.chars().skip(count - keep).collect();
    format!("... {tail}")
}

fn resolve_project_path(explicit: Option<&str>) -> Result<String, String> {
    match explicit {
        Some(path) => {
            let candidate = Path::new(path);
            let abs = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                env::current_dir()
                    .map_err(|error| format!("could not read current directory: {error}"))?
                    .join(candidate)
            };
            let canonical = sikemux_process::files::real_path(&abs).unwrap_or(abs);
            Ok(canonical.to_string_lossy().into_owned())
        }
        None => current_project(),
    }
}

fn core_socket() -> Result<PathBuf, String> {
    if let Some(socket) = env::var_os("SIKEMUX_SOCKET") {
        let path = PathBuf::from(socket);
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    Ok(crate::headless::launch()?.socket)
}

pub(super) fn score(args: &[String]) -> Result<i32, String> {
    let Some((subcommand, rest)) = args.split_first() else {
        print!("{}", command_help("score").unwrap_or_default());
        return Ok(0);
    };
    if subcommand != "record" {
        return Err(format!(
            "unknown score subcommand '{subcommand}'; see `sikemux help score`"
        ));
    }
    let options = parse_record(rest)?;
    let metric = options
        .metric
        .filter(|name| !name.trim().is_empty())
        .ok_or("score record requires --metric <name>")?;
    let value = options
        .value
        .ok_or("score record requires --value <number>")?;
    let project = resolve_project_path(options.project.as_deref())?;

    let (verified, exit_code, output) = match options.cmd.as_deref() {
        Some(cmd) => {
            let (code, summary) = run_verifier(cmd)?;
            (
                code == 0,
                Some(code),
                (!summary.is_empty()).then_some(summary),
            )
        }
        None => (true, None, None),
    };

    let payload = json!({
        "project": project,
        "goalId": options.goal_id,
        "topic": options.topic,
        "metric": metric,
        "value": value,
        "cmd": options.cmd,
        "exitCode": exit_code,
        "output": output,
        "verified": verified,
    });

    let socket = core_socket()?;
    let answer = crate::headless::runtime()?.block_on(async {
        let (core, _events) = CoreClient::connect(&socket)
            .await
            .map_err(|error| format!("could not connect to Sikemux core: {error}"))?;
        core.call("roomScoreRecord", payload)
            .await
            .map_err(|error| error.to_string())
    })?;

    if options.json {
        println!("{answer}");
    } else {
        let topic = answer
            .get("topic")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("#project");
        let id = answer
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?");
        if verified {
            println!("recorded {metric}={value} [coreVerified] in {topic} ({id})");
        } else {
            let code = exit_code.unwrap_or(1);
            println!("recorded {metric}={value} [failed exit {code}] in {topic} ({id})");
        }
    }

    if verified {
        Ok(0)
    } else {
        Ok(exit_code.filter(|code| *code != 0).unwrap_or(1))
    }
}
