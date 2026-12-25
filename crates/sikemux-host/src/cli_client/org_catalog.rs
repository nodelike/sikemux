//! `sikemux org-catalog`: inspect org projects, clone catalog repos with automatic
//! short-lived Git credentials, perform audited break-glass joins, and manage org RBAC settings.

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;

use super::command_help;

pub(super) fn org_catalog(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", command_help("org-catalog").unwrap_or_default());
        return Ok(0);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(run_async(sub, rest))
}

async fn run_async(sub: &str, args: &[String]) -> Result<i32, String> {
    let socket = match flag_value(args, "--socket") {
        Some(path) => std::path::PathBuf::from(path),
        None => sikemux_core::default_socket_path()
            .ok_or_else(|| "home directory is unavailable".to_owned())?,
    };
    let (core, _events) = CoreClient::connect(&socket)
        .await
        .map_err(|error| format!("could not reach the Sikemux core: {error}"))?;

    let org_id = require_flag(args, "--org", "org-catalog requires --org <ORG_ID>")?;

    match sub {
        "list" => {
            let answer = core
                .call("org_catalog.list", json!({ "orgId": org_id }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "clone" => {
            let project_id = require_flag(
                args,
                "--project",
                "org-catalog clone requires --project <PROJECT_ID>",
            )?;
            let mut params = serde_json::Map::new();
            params.insert("orgId".into(), json!(org_id));
            params.insert("projectId".into(), json!(project_id));
            if let Some(alias) = flag_value(args, "--repo") {
                params.insert("repoAlias".into(), json!(alias));
            }
            if let Some(repo_id) = flag_value(args, "--repo-id") {
                params.insert("repoId".into(), json!(repo_id));
            }
            if let Some(space) = flag_value(args, "--space") {
                params.insert("space".into(), json!(space));
            }
            if let Some(dir) = flag_value(args, "--dir") {
                params.insert("targetDir".into(), json!(dir));
            }
            let answer = core
                .call("org_catalog.clone_repo", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "break-glass" => {
            let project_id = require_flag(
                args,
                "--project",
                "org-catalog break-glass requires --project <PROJECT_ID>",
            )?;
            let reason = require_flag(
                args,
                "--reason",
                "org-catalog break-glass requires --reason <TEXT> (at least 5 characters)",
            )?;
            let answer = core
                .call(
                    "org_catalog.break_glass",
                    json!({
                        "orgId": org_id,
                        "projectId": project_id,
                        "reason": reason,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "rbac-settings" => {
            let project_creation = flag_value(args, "--project-creation");
            let bitbucket_local_mode = flag_value(args, "--bitbucket-local-mode");
            let answer = if project_creation.is_some() || bitbucket_local_mode.is_some() {
                let mut params = serde_json::Map::new();
                params.insert("orgId".into(), json!(org_id));
                if let Some(policy) = project_creation {
                    params.insert("projectCreation".into(), json!(policy));
                }
                if let Some(mode) = bitbucket_local_mode {
                    params.insert("bitbucketLocalMode".into(), json!(mode));
                }
                core.call("org_catalog.update_rbac_settings", Value::Object(params))
                    .await
                    .map_err(|error| error.to_string())?
            } else {
                core.call("org_catalog.rbac_settings", json!({ "orgId": org_id }))
                    .await
                    .map_err(|error| error.to_string())?
            };
            print_json(&answer)?;
            Ok(0)
        }
        other => Err(format!(
            "unknown org-catalog subcommand {other:?}; expected list, clone, break-glass, or rbac-settings"
        )),
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_owned());
        }
    }
    None
}

fn require_flag(args: &[String], flag: &str, message: &str) -> Result<String, String> {
    flag_value(args, flag)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| message.to_owned())
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    sikemux_hostkit::outln!("{text}");
    Ok(())
}
