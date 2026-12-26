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

    match sub {
        "sync" => {
            let mut params = serde_json::Map::new();
            if let Some(org_id) = flag_value(args, "--org") {
                params.insert("orgId".into(), json!(org_id));
            }
            let answer = core
                .call("org_catalog.sync", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "link-repo" => {
            let project_id = require_flag(
                args,
                "--project",
                "org-catalog link-repo requires --project <LOCAL_PROJECT_ID>",
            )?;
            let org_repo_id = require_flag(
                args,
                "--repo-id",
                "org-catalog link-repo requires --repo-id <ORG_REPO_ID>",
            )?;
            let mut params = serde_json::Map::new();
            params.insert("projectId".into(), json!(project_id));
            params.insert("orgRepoId".into(), json!(org_repo_id));
            if let Some(path) = flag_value(args, "--path") {
                params.insert("path".into(), json!(path));
            }
            if args.iter().any(|arg| arg == "--scan") {
                params.insert("scan".into(), json!(true));
            }
            let answer = core
                .call("org_catalog.link_repo", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "connect-project" => {
            let local_project_id = require_flag(
                args,
                "--local-project",
                "org-catalog connect-project requires --local-project <LOCAL_PROJECT_ID>",
            )?;
            let org_id = require_flag(
                args,
                "--org",
                "org-catalog connect-project requires --org <ORG_ID>",
            )?;
            let org_project_id = require_flag(
                args,
                "--project",
                "org-catalog connect-project requires --project <ORG_PROJECT_ID>",
            )?;
            let answer = core
                .call(
                    "org_catalog.connect_project",
                    json!({
                        "localProjectId": local_project_id,
                        "orgId": org_id,
                        "orgProjectId": org_project_id,
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "keep-local" => {
            let project_id = require_flag(
                args,
                "--project",
                "org-catalog keep-local requires --project <LOCAL_PROJECT_ID>",
            )?;
            let answer = core
                .call("org_catalog.keep_local", json!({ "projectId": project_id }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "scan-and-link" => {
            let root_dir = require_flag(
                args,
                "--root",
                "org-catalog scan-and-link requires --root <DIR>",
            )?;
            let mut params = serde_json::Map::new();
            params.insert("rootDir".into(), json!(root_dir));
            if let Some(org_id) = flag_value(args, "--org") {
                params.insert("orgId".into(), json!(org_id));
            }
            if let Some(depth_raw) = flag_value(args, "--max-depth") {
                let depth = depth_raw
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --max-depth value {depth_raw:?}"))?;
                params.insert("maxDepth".into(), json!(depth));
            }
            if args.iter().any(|arg| arg == "--dry-run") {
                params.insert("dryRun".into(), json!(true));
            }
            let answer = core
                .call("org_catalog.scan_and_link", Value::Object(params))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "list" => {
            let org_id = require_flag(args, "--org", "org-catalog list requires --org <ORG_ID>")?;
            let answer = core
                .call("org_catalog.list", json!({ "orgId": org_id }))
                .await
                .map_err(|error| error.to_string())?;
            print_json(&answer)?;
            Ok(0)
        }
        "clone" => {
            let org_id = require_flag(args, "--org", "org-catalog clone requires --org <ORG_ID>")?;
            let project_id = require_flag(
                args,
                "--project",
                "org-catalog clone requires --project <PROJECT_ID>",
            )?;
            let mut params = serde_json::Map::new();
            params.insert("orgId".into(), json!(org_id));
            params.insert("projectId".into(), json!(project_id));
            if let Some(local_project_id) = flag_value(args, "--local-project") {
                params.insert("localProjectId".into(), json!(local_project_id));
            }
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
            let org_id = require_flag(
                args,
                "--org",
                "org-catalog break-glass requires --org <ORG_ID>",
            )?;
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
            let org_id = require_flag(
                args,
                "--org",
                "org-catalog rbac-settings requires --org <ORG_ID>",
            )?;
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
            "unknown org-catalog subcommand {other:?}; expected list, sync, clone, link-repo, scan-and-link, connect-project, keep-local, break-glass, or rbac-settings"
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
