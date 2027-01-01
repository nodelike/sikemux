//! `sikemux worktree`: sync parallel worker worktrees on the local core.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::{command_help, current_project};

pub(super) fn worktree(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("worktree").unwrap_or_default());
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
        "sync-all" => {
            let project = match flag_value(args, "--project")
                .or_else(|| args.first().filter(|arg| !arg.starts_with("--")).cloned())
            {
                Some(project) => project,
                None => current_project()?,
            };
            let skip_dirty = args.iter().any(|arg| arg == "--skip-dirty");
            let include_busy = args.iter().any(|arg| arg == "--include-busy");
            let fetch = args.iter().any(|arg| arg == "--fetch");
            let answer = core
                .call(
                    "syncAllWorktrees",
                    json!({
                        "project": project,
                        "skipDirty": skip_dirty,
                        "includeBusy": include_busy,
                        "fetch": fetch,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "worktree has no '{other}' subcommand; use sync-all"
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
