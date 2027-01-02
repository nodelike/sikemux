//! Rows for the tools a coding agent brings itself, such as Claude Code's subagents, web
//! searches and wakeups, and for shell commands, each in the verb of what it did rather
//! than the first word of its title.

use serde_json::{Map, Value};
use sikemux_view::chat::{ToolAction, ToolCall, ToolRow};

use super::kinds;
use super::row::{activity, basename, duration, tool_name};

pub(super) fn reword(
    tool: &ToolCall,
    args: &Map<String, Value>,
    row: &mut ToolRow,
    full_input: Option<&Value>,
) {
    if row.server.is_some() {
        return;
    }
    if row.action == ToolAction::Execute {
        if let Some(said) = kinds::typed_command(tool, full_input)
            .as_deref()
            .and_then(kinds::said)
        {
            row.verb = said.verb.map(str::to_owned);
            row.icon = said.icon.map(str::to_owned);
            row.target = said.target;
            row.detail = said.detail;
            row.activity = said.verb.map(|verb| activity(verb, &row.target));
        }
        return;
    }
    let Some(name) = tool_name(tool) else {
        return;
    };
    let text = |key: &str| {
        let line = args.get(key)?.as_str()?.lines().next()?.trim();
        (!line.is_empty()).then(|| line.to_owned())
    };
    let (verb, icon) = match name {
        "Agent" | "Task" => {
            row.detail = text("subagent_type");
            ("delegate", "agents")
        }
        "Write" | "write_file" | "write" => {
            if row.path.is_none() && row.target.eq_ignore_ascii_case(name) {
                row.target.clear();
            }
            ("write", "file-plus")
        }
        "WebSearch" | "search_web" | "websearch" => {
            if let Some(target) = text("query") {
                row.target = target;
            } else if row.target.eq_ignore_ascii_case(name) {
                row.target.clear();
            }
            row.detail = text("domain").or_else(|| (!row.target.is_empty()).then(|| "web".into()));
            ("search", "search")
        }
        "WebFetch" | "webfetch" => {
            if let Some(url) = text("url") {
                let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
                let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
                row.target = host.to_owned();
                row.detail = (!path.is_empty()).then(|| format!("/{path}"));
            } else if row.target.eq_ignore_ascii_case(name) {
                row.target.clear();
            }
            row.path = None;
            ("read", "globe")
        }
        "ToolSearch" => {
            if let Some(target) = text("query").map(|query| loaded(&query)) {
                row.target = target;
            }
            ("load", "plug")
        }
        "Skill" | "skill" => {
            if let Some(target) = text("skill").or_else(|| text("name")) {
                row.target = target;
            } else if row.target.eq_ignore_ascii_case(name) {
                row.target.clear();
            }
            ("skill", "book")
        }
        "AskUserQuestion" => ("ask", "message"),
        "Monitor" => {
            if let Some(target) = text("description").or_else(|| text("command")) {
                row.target = target;
            }
            ("watch", "eye")
        }
        "TaskStop" | "KillShell" => {
            if let Some(target) = text("task_id").or_else(|| text("shell_id")) {
                row.target = target;
            }
            ("stop", "stop")
        }
        "SendMessage" => {
            if let Some(target) = text("to") {
                row.target = target;
            }
            row.detail = text("summary");
            ("message", "message")
        }
        "ListAgents" => {
            row.target = "agents".into();
            ("list", "agents")
        }
        "ScheduleWakeup" => {
            let seconds = args.get("delaySeconds").and_then(Value::as_f64);
            row.target = match seconds {
                Some(seconds) => duration(seconds * 1000.),
                None => "no more".into(),
            };
            row.detail = text("reason");
            ("sleep", "timer")
        }
        "Artifact" => {
            if let Some(target) = text("title")
                .or_else(|| text("file_path").map(|path| basename(&path).to_owned()))
                .or_else(|| text("url"))
            {
                row.target = target;
            }
            let verb = match text("action").as_deref() {
                None | Some("publish") => "publish",
                Some("read") => "read",
                Some("list") => "list",
                Some("delete") => "delete",
                Some(_) => "open",
            };
            (verb, "share")
        }
        "StructuredOutput" => {
            row.target = "structured result".into();
            ("answer", "check")
        }
        "Workflow" => {
            if let Some(target) =
                text("name").or_else(|| text("scriptPath").map(|path| basename(&path).to_owned()))
            {
                row.target = target;
            }
            ("workflow", "workflow")
        }
        "SendUserFile" => {
            let files = args.get("files").and_then(Value::as_array);
            let joined = files
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(basename)
                .collect::<Vec<_>>()
                .join(", ");
            row.target = if joined.is_empty() {
                "files".into()
            } else {
                joined
            };
            ("send", "upload")
        }
        "PushNotification" => {
            if let Some(target) = text("message") {
                row.target = target;
            }
            ("notify", "message")
        }
        "schedule" => {
            let seconds = args.get("DurationSeconds").and_then(Value::as_f64);
            let cron = text("CronExpression");
            let prompt = text("Prompt");
            if let Some(seconds) = seconds {
                row.target = duration(seconds * 1000.);
                row.detail = prompt;
                ("wait", "timer")
            } else if let Some(cron) = cron {
                row.target = cron;
                row.detail = prompt;
                ("schedule", "timer")
            } else {
                row.target = prompt.unwrap_or_else(|| "timer".into());
                ("schedule", "timer")
            }
        }
        "manage_task" => {
            let task = text("TaskId").map(|id| basename(&id).to_owned());
            match text("Action").as_deref() {
                Some("list") => {
                    row.target = "background tasks".into();
                    ("list", "terminal")
                }
                Some("status") => {
                    row.target = task.unwrap_or_else(|| "background task".into());
                    ("check", "log-lines")
                }
                Some("kill") => {
                    row.target = task.unwrap_or_else(|| "background task".into());
                    ("stop", "stop")
                }
                Some("send_input") => {
                    row.target = task.unwrap_or_else(|| "background task".into());
                    row.detail = text("Input");
                    ("send", "terminal")
                }
                _ => {
                    row.target = task.unwrap_or_else(|| "background tasks".into());
                    ("task", "terminal")
                }
            }
        }
        "invoke_subagent" => {
            row.target = text("Role")
                .or_else(|| text("TypeName"))
                .unwrap_or_else(|| "subagent".into());
            row.detail = text("Prompt");
            ("delegate", "agents")
        }
        "define_subagent" => {
            row.target = text("Name").unwrap_or_else(|| "subagent".into());
            row.detail = text("Description");
            ("define", "agents")
        }
        "manage_subagents" => match text("Action").as_deref() {
            Some("list") => {
                row.target = "subagents".into();
                ("list", "agents")
            }
            Some("kill_all") => {
                row.target = "all subagents".into();
                ("stop", "stop")
            }
            Some("kill") => {
                row.target = match args.get("ConversationIds") {
                    Some(Value::Array(ids)) if !ids.is_empty() => {
                        if ids.len() == 1 {
                            "1 subagent".into()
                        } else {
                            format!("{} subagents", ids.len())
                        }
                    }
                    Some(Value::Number(count)) => match count.as_u64() {
                        Some(1) => "1 subagent".into(),
                        Some(n) => format!("{n} subagents"),
                        None => "subagents".into(),
                    },
                    _ => "subagents".into(),
                };
                ("stop", "stop")
            }
            _ => {
                row.target = "subagents".into();
                ("agents", "agents")
            }
        },
        "send_message" => {
            if let Some(target) = text("Recipient") {
                row.target = target;
            }
            row.detail = text("Message");
            ("message", "message")
        }
        "ask_question" => {
            row.target = match args.get("questions") {
                Some(Value::Array(items)) => items
                    .first()
                    .and_then(|item| item.get("question"))
                    .and_then(Value::as_str)
                    .and_then(|q| q.lines().next())
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| match items.len() {
                        1 => "a question".into(),
                        n => format!("{n} questions"),
                    }),
                Some(Value::Number(count)) => match count.as_u64() {
                    Some(1) => "a question".into(),
                    Some(n) => format!("{n} questions"),
                    None => "a question".into(),
                },
                _ => "a question".into(),
            };
            ("ask", "message")
        }
        "run_workflow" => {
            row.target = text("Description")
                .or_else(|| text("ScriptPath").map(|path| basename(&path).to_owned()))
                .unwrap_or_else(|| "workflow".into());
            ("workflow", "workflow")
        }
        "swarm" => {
            let action = text("action");
            row.target = text("name")
                .or_else(|| text("title"))
                .or_else(|| text("model"))
                .unwrap_or_else(|| "swarm".into());
            row.detail = text("brief");
            let verb = match action.as_deref() {
                Some("add") => "add",
                Some("kill") => "stop",
                Some("status") => "status",
                Some("models") => "list",
                Some("model") => "model",
                Some("title") => "title",
                _ => "swarm",
            };
            (verb, "agents")
        }
        "list_resources" => {
            row.target = match text("ServerName") {
                Some(server) => format!("{server} resources"),
                None => "resources".into(),
            };
            ("list", "plug")
        }
        "read_resource" => {
            row.target = text("Uri")
                .or_else(|| text("ServerName"))
                .unwrap_or_else(|| "resource".into());
            ("read", "plug")
        }
        _ => return,
    };
    row.verb = Some(verb.to_owned());
    row.icon = Some(icon.to_owned());
    row.activity = Some(activity(verb, &row.target));
    if row.detail.as_deref().is_some_and(|detail| {
        detail.eq_ignore_ascii_case(&row.target) || detail.eq_ignore_ascii_case(verb)
    }) {
        row.detail = None;
    }
}

/// The tools a search for tools loaded, by their own names: `select:mcp__s__a,b` as `a, b`.
fn loaded(query: &str) -> String {
    match query.strip_prefix("select:") {
        Some(names) => names
            .split(',')
            .map(|name| name.trim().rsplit("__").next().unwrap_or_default())
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        None => query.to_owned(),
    }
}
