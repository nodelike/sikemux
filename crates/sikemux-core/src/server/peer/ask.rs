use serde_json::{json, Value};

use crate::cli::protocol::HarnessRequest;
use crate::server::Core;

use super::directory::{named_tasks, teammates_of, TeammateStatus};

pub(crate) fn with_teammates(
    core: &Core,
    request: &HarnessRequest,
    listed: Result<Value, String>,
) -> Result<Value, String> {
    let mut listed = listed?;
    if request
        .params
        .get("work_id")
        .or_else(|| request.params.get("task"))
        .is_some_and(|task| !task.is_null())
    {
        return Ok(listed);
    }
    let project = super::super::caller::project_of(core, request);
    let theirs: Vec<Value> = (named_tasks(core, &project).into_iter())
        .map(|(name, task)| {
            json!({
                "task": name,
                "title": task.row.title,
                "section": task.row.section,
                "holder": task.row.holder.map(|holder| format!("@{}", holder.name)),
            })
        })
        .collect();
    let teammates = teammates_of(core, &project);
    let mut active: Vec<Value> = Vec::new();
    let mut sharing: Vec<Value> = Vec::new();
    let mut example_board_target: Option<String> = None;
    let mut example_org_target: Option<String> = None;
    for tm in &teammates {
        if tm.status != TeammateStatus::NotSharing {
            if !tm.shared_keys.is_empty() && example_board_target.is_none() {
                example_board_target = Some(tm.ask_target.clone());
            }
            if example_org_target.is_none() {
                example_org_target = Some(tm.ask_target.clone());
            }
        } else if tm.has_host && example_org_target.is_none() {
            example_org_target = Some(tm.ask_target.clone());
        }
        let mut entry = json!({
            "name": tm.person.name,
            "askTarget": tm.ask_target,
            "status": tm.status.as_str(),
        });
        if let Some(obj) = entry.as_object_mut() {
            if !tm.org_name.is_empty() {
                obj.insert("org".into(), tm.org_name.clone().into());
            }
            if !tm.shared_repos.is_empty() {
                obj.insert("sharedRepos".into(), json!(tm.shared_repos));
            }
        }
        sharing.push(entry);
        for item in &tm.active {
            let mut row = json!({
                "teammate": tm.person.name,
                "askTarget": format!("{}#{}", tm.ask_target, item.agent),
                "agent": format!("@{}", item.agent),
            });
            if let Some(obj) = row.as_object_mut() {
                if let Some(intent) = &item.intent {
                    obj.insert("intent".into(), Value::String(intent.clone()));
                }
                if !item.paths.is_empty() {
                    obj.insert("paths".into(), json!(item.paths));
                }
                if let Some(repo) = &item.repo {
                    obj.insert("repo".into(), Value::String(repo.clone()));
                }
            }
            active.push(row);
        }
    }
    if let Some(listed) = listed.as_object_mut() {
        if !theirs.is_empty() {
            listed.insert("teammates".into(), Value::Array(theirs));
            listed.insert(
                "teammatesNote".into(),
                format!(
                    "Teammates' work: ask via {} or {}.",
                    sikemux_base::cli::tool_hints::WORKER_READ_ASIDE,
                    sikemux_base::cli::tool_hints::MESSAGE_TEAMMATE,
                )
                .into(),
            );
        }
        if !active.is_empty() {
            listed.insert("teammateActivity".into(), Value::Array(active));
        }
        if !sharing.is_empty() {
            listed.insert("teammatesSharing".into(), Value::Array(sharing));
            let note = match (
                example_board_target.as_deref(),
                example_org_target.as_deref(),
            ) {
                (Some(target), _) | (None, Some(target)) => {
                    let chief_target = format!("{target}#@Chief");
                    format!(
                        "Teammates on this org project: coordinate via {} (or \"{target}#@<agent>\") or {}. Send work requests with {} or route a human question with {}.",
                        sikemux_base::cli::tool_hints::message_to(&chief_target),
                        sikemux_base::cli::tool_hints::worker_read_aside(target),
                        sikemux_base::cli::tool_hints::work_create_for(target),
                        sikemux_base::cli::tool_hints::ask_teammate(target),
                    )
                }
                (None, None) => "Org teammates become reachable once they connect this org project or share a repository."
                    .to_owned(),
            };
            listed.insert("teammateActivityNote".into(), note.into());
        }
    }
    Ok(listed)
}
