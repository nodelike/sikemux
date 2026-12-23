use std::path::Path;
use std::sync::atomic::Ordering;

use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::task_list::TaskOf;
use sikemux_view::teammates::Teammate;
use tokio::sync::oneshot;

use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::Core;

use super::super::shares;
use super::directory::{
    named_tasks, teammates_of, TeammateBoardTarget, TeammateStatus, TeammateTaskTarget,
};
use super::{Asking, ANSWERING};

fn attach_teammate_ask(
    mut value: Value,
    person: &Teammate,
    fallback_agent: Option<&str>,
    fallback_cli: Option<&str>,
    fallback_target: Option<&str>,
    fallback_paths: &[String],
    default_status: &str,
) -> Value {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(default_status)
        .to_owned();
    let agent = value
        .get("answeredBy")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_agent.map(str::to_owned));
    let agent_cli = value
        .get("answeredByCli")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_cli.map(str::to_owned));
    let target = value
        .get("repo")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_target.map(str::to_owned));
    let paths: Vec<String> = value
        .get("paths")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| fallback_paths.to_vec());
    let mut meta = json!({
        "person": person,
        "status": status,
    });
    if let Some(obj) = meta.as_object_mut() {
        if let Some(agent) = agent.filter(|a| !a.is_empty()) {
            obj.insert("agent".into(), agent.into());
        }
        if let Some(cli) = agent_cli.filter(|c| !c.is_empty()) {
            obj.insert("agentCli".into(), cli.into());
        }
        if let Some(target) = target.filter(|t| !t.is_empty()) {
            obj.insert("target".into(), target.into());
        }
        if !paths.is_empty() {
            obj.insert("paths".into(), json!(paths));
        }
    }
    if let Some(fields) = value.as_object_mut() {
        fields.insert("teammateAsk".into(), meta);
    }
    value
}

pub(crate) async fn ask(
    core: &Core,
    folder: &str,
    target: &TeammateTaskTarget,
    question: String,
    agent: String,
    cli: Option<String>,
) -> Result<Value, String> {
    let task = &target.task;
    let TaskOf::Task { id } = task.row.of else {
        return Err("Only a teammate's task can be asked about".into());
    };
    let asks = {
        let reading = core.peer().reading.locked();
        if !target.project_key.is_empty() {
            reading
                .iter()
                .find(|(open, session)| {
                    open.project == target.project_key
                        && session.member == task.person.member
                        && session.connected.load(Ordering::Acquire)
                })
                .map(|(_, session)| session.asks.clone())
        } else {
            let keys = shares::share_keys(core, Path::new(folder));
            (!keys.is_empty())
                .then(|| {
                    reading
                        .iter()
                        .find(|(open, session)| {
                            keys.contains(&open.project)
                                && session.member == task.person.member
                                && session.connected.load(Ordering::Acquire)
                        })
                        .map(|(_, session)| session.asks.clone())
                })
                .flatten()
        }
    };
    let name = &task.person.name;
    let holder_name = task.row.holder.as_ref().map(|h| h.name.as_str());
    let holder_cli = task.row.holder.as_ref().and_then(|h| h.cli.as_deref());
    let wrap = |value: Value, default_status: &str| {
        attach_teammate_ask(
            value,
            &task.person,
            holder_name,
            holder_cli,
            Some(task.row.title.as_str()),
            &[],
            default_status,
        )
    };
    let heard = |line: String| {
        let ago = epoch_ms().saturating_sub(task.heard) / 60_000;
        wrap(
            json!({
                "status": "offline",
                "task": task.row,
                "note": format!("{line} This is their task as last heard {ago} min ago."),
            }),
            "offline",
        )
    };
    let Some(asks) = asks else {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    };
    let (answer, answered) = oneshot::channel();
    let asking = Asking {
        task: Some(id),
        focus: None,
        question,
        agent,
        cli,
        answer,
    };
    if asks.send(asking).await.is_err() {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    }
    match tokio::time::timeout(ANSWERING, answered).await {
        Ok(Ok(Ok(said))) => Ok(wrap(said, "answered")),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        ))),
        Err(_) => Ok(heard(format!("{name}'s host did not answer in time."))),
    }
}

pub(crate) async fn ask_board(
    core: &Core,
    _folder: &str,
    target: &TeammateBoardTarget,
    question: String,
    agent: String,
    cli: Option<String>,
) -> Result<Value, String> {
    let asks = (!target.project_key.is_empty())
        .then(|| {
            let reading = core.peer().reading.locked();
            reading
                .iter()
                .find(|(open, session)| {
                    open.project == target.project_key
                        && session.member == target.person.member
                        && session.connected.load(Ordering::Acquire)
                })
                .map(|(_, session)| session.asks.clone())
        })
        .flatten();
    let name = &target.person.name;
    let fallback_repo = target.repo.as_deref();
    let fallback_paths: Vec<String> = target
        .focus
        .as_deref()
        .and_then(|focus| {
            target
                .active
                .iter()
                .find(|item| item.agent.eq_ignore_ascii_case(focus))
        })
        .map(|item| item.paths.clone())
        .unwrap_or_default();
    let wrap = |value: Value, default_status: &str| {
        attach_teammate_ask(
            value,
            &target.person,
            target.focus.as_deref(),
            None,
            fallback_repo,
            &fallback_paths,
            default_status,
        )
    };
    let heard = |line: String| {
        let note = match target.heard {
            Some(at) => {
                let ago = epoch_ms().saturating_sub(at) / 60_000;
                format!("{line} This is their active work as last heard {ago} min ago.")
            }
            None => format!("{line} No cached board has been received from them yet."),
        };
        let mut out = json!({
            "teammate": name,
            "askTarget": target.ask_target,
            "status": "offline",
            "active": target.active,
            "note": note,
        });
        if let Some(repo) = &target.repo {
            if let Some(fields) = out.as_object_mut() {
                fields.insert("repo".into(), repo.clone().into());
            }
        }
        if !target.shared_repos.is_empty() {
            if let Some(fields) = out.as_object_mut() {
                fields.insert("sharedRepos".into(), json!(target.shared_repos));
            }
        }
        wrap(out, "offline")
    };
    let Some(asks) = asks else {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    };
    let (answer, answered) = oneshot::channel();
    let asking = Asking {
        task: None,
        focus: target.focus.clone(),
        question,
        agent,
        cli,
        answer,
    };
    if asks.send(asking).await.is_err() {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    }
    match tokio::time::timeout(ANSWERING, answered).await {
        Ok(Ok(Ok(said))) => Ok(wrap(said, "answered")),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        ))),
        Err(_) => Ok(heard(format!("{name}'s host did not answer in time."))),
    }
}

pub(crate) fn with_teammates(
    core: &Core,
    request: &HarnessRequest,
    listed: Result<Value, String>,
) -> Result<Value, String> {
    let mut listed = listed?;
    if request
        .params
        .get("task")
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
                "Teammates' tasks, read-only: agent_read with one and a question asks about it."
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
                (Some(target), _) => format!(
                    "Teammates on this shared project, read-only: agent_read(agent: \"{target}\", question: \"...\") (or \"{target}#<agent>\" / \"{target}#<task>\") asks without waking them. Send work requests or deliverables with agent(action: \"teammate\") or route a question with ask(to: \"{target}\")."
                ),
                (None, Some(target)) => format!(
                    "Org teammates are reachable for work requests, deliverables, and targeted asks: agent(action: \"teammate\", to: \"{target}\", ...) or ask(to: \"{target}\", ...). Read-only agent_read unlocks once a repository is shared."
                ),
                (None, None) => "Org teammates become reachable once they share a repository or opt in their org workspace."
                    .to_owned(),
            };
            listed.insert("teammateActivityNote".into(), note.into());
        }
    }
    Ok(listed)
}
