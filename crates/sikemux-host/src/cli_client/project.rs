//! `sikemux project`: manage attached repositories on `0/1/N`-repo projects.

use std::path::PathBuf;

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::{command_help, current_project};

pub(super) fn project(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("project").unwrap_or_default());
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
        "repos" => {
            let answer = core
                .call("projectRepos", json!({ "projectId": project }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "attach-repo" => {
            let raw_path = positional(args, 0).ok_or("project attach-repo needs a repo PATH")?;
            let path = resolve_path(&raw_path)?;
            let name = flag_value(args, "--name");
            let primary = args.iter().any(|arg| arg == "--primary");
            let answer = core
                .call(
                    "attachProjectRepo",
                    json!({
                        "projectId": project,
                        "path": path,
                        "name": name,
                        "primary": primary,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "detach-repo" => {
            let repo = positional(args, 0).ok_or("project detach-repo needs a REPO id or name")?;
            let answer = core
                .call(
                    "detachProjectRepo",
                    json!({
                        "projectId": project,
                        "repoId": repo,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "primary-repo" => {
            let repo = positional(args, 0).ok_or("project primary-repo needs a REPO id or name")?;
            let answer = core
                .call(
                    "setPrimaryProjectRepo",
                    json!({
                        "projectId": project,
                        "repoId": repo,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "attach-folder" => {
            let raw_path =
                positional(args, 0).ok_or("project attach-folder needs a folder PATH")?;
            let path = resolve_path(&raw_path)?;
            let name = flag_value(args, "--name");
            let answer = core
                .call(
                    "attachProjectFolder",
                    json!({
                        "projectId": project,
                        "path": path,
                        "name": name,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "detach-folder" => {
            let folder =
                positional(args, 0).ok_or("project detach-folder needs a FOLDER id or name")?;
            let answer = core
                .call(
                    "detachProjectFolder",
                    json!({
                        "projectId": project,
                        "folderId": folder,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "unknown `sikemux project` subcommand `{other}`; run `sikemux help project`"
        )),
    }
}

fn resolve_path(raw: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        return Ok(path);
    }
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    Ok(cwd.join(path))
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

fn positional(args: &[String], want: usize) -> Option<String> {
    let mut index = 0;
    let mut seen = 0;
    while let Some(arg) = args.get(index) {
        if matches!(arg.as_str(), "--project" | "--name") {
            index += 2;
            continue;
        }
        if arg.starts_with("--") {
            index += 1;
            continue;
        }
        if seen == want {
            return Some(arg.clone());
        }
        seen += 1;
        index += 1;
    }
    None
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = sikemux_base::json::to_string_pretty(value).map_err(|error| error.to_string())?;
    sikemux_hostkit::outln!("{text}");
    Ok(())
}
