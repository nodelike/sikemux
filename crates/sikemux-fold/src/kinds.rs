//! What kind of tool a call is and what it did, which a run of calls is counted and
//! worded by: a shell command by what the command does, our tools by their name, an MCP
//! server's by the service it reaches.

use serde_json::{Map, Value};
use sikemux_view::chat::{ToolAction, ToolCall, ToolFamily, ToolIntent};

use super::row::{agent_arg_value, tool_name};
use super::servers;
use super::tools::{sikemux_tool_name, sikemux_tool_of};

/// Calls the reader never needs to see as calls: they show as themselves, or only load
/// what the agent goes on to use.
const HOUSEKEEPING: &[&str] = &[
    "ToolSearch",
    "Skill",
    "StructuredOutput",
    "guide",
    "skills",
    "gif",
    "page_preview",
    "page_show",
    "sign_in",
    "ask",
    "AskUserQuestion",
    "ask_question",
    "mark_chapter",
];

const PICTURES: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "heic", "bmp", "tiff", "avif",
];

pub(super) struct Kind {
    pub family: ToolFamily,
    pub intent: ToolIntent,
    pub subject: Option<String>,
    pub within: Option<String>,
}

pub(super) fn kind(
    tool: &ToolCall,
    args: &Map<String, Value>,
    action: ToolAction,
    server: Option<&str>,
) -> Kind {
    let called = sikemux_tool_of(&tool.title, tool.raw_input.as_ref(), args);
    let is_ours_spec = |candidate: &str| {
        super::tool_rows::SPECS
            .iter()
            .any(|(spec_name, spec)| spec.plugin.is_none() && *spec_name == candidate)
    };
    let ours = (sikemux_tool_name(&tool.title) != tool.title.trim()
        || (server.is_none() && is_ours_spec(called.as_ref())))
    .then_some(called.as_ref());
    let name = ours
        .or_else(|| tool_name(tool))
        .or_else(|| server.and(Some(tool.title.as_str())))
        .unwrap_or_default();
    let name = match server {
        Some(_) => name.rsplit("__").next().unwrap_or(name),
        None => name,
    };
    let plain = |family, intent| Kind {
        family,
        intent,
        subject: None,
        within: None,
    };
    let setup = server.is_some_and(|server| servers::is_jira(server, name))
        && servers::JIRA_SETUP.contains(&name);
    if HOUSEKEEPING.contains(&name) || setup {
        return plain(ToolFamily::Housekeeping, ToolIntent::Use);
    }
    if let Some(kind) = named(name, tool, args) {
        return kind;
    }
    if let Some(server) = server.filter(|_| ours.is_none()) {
        return plain(service(server, name), service_intent(name));
    }
    // Sikemux's own non-file tools (memory, decide, triggers, vault, mail, space, etc.)
    // must never fall through to `ToolFamily::Files` just because their spec kind is edit/read.
    if ours.is_some() {
        let intent = match action {
            ToolAction::Read => ToolIntent::Read,
            ToolAction::Edit => ToolIntent::Edit,
            ToolAction::Delete => ToolIntent::Delete,
            ToolAction::Move => ToolIntent::Move,
            ToolAction::Search => ToolIntent::Search,
            ToolAction::Fetch => ToolIntent::Fetch,
            ToolAction::SwitchMode => ToolIntent::Mode,
            ToolAction::Execute | ToolAction::Think | ToolAction::Mcp | ToolAction::Other => {
                ToolIntent::Use
            }
        };
        return plain(ToolFamily::Other, intent);
    }
    match action {
        ToolAction::Execute => command(tool),
        ToolAction::Read if tool.path.as_deref().is_some_and(is_picture) => {
            plain(ToolFamily::Files, ToolIntent::View)
        }
        ToolAction::Read => plain(ToolFamily::Files, ToolIntent::Read),
        ToolAction::Edit if tool.name.as_deref() == Some("Write") => {
            plain(ToolFamily::Files, ToolIntent::Write)
        }
        ToolAction::Edit => plain(ToolFamily::Files, ToolIntent::Edit),
        ToolAction::Delete => plain(ToolFamily::Files, ToolIntent::Delete),
        ToolAction::Move => plain(ToolFamily::Files, ToolIntent::Move),
        ToolAction::Search => plain(ToolFamily::Files, ToolIntent::Search),
        ToolAction::Fetch => plain(ToolFamily::Web, ToolIntent::Fetch),
        ToolAction::SwitchMode => plain(ToolFamily::Other, ToolIntent::Mode),
        ToolAction::Think | ToolAction::Mcp | ToolAction::Other => {
            plain(ToolFamily::Other, ToolIntent::Use)
        }
    }
}

/// A tool known by its name: ours, an agent's own, or Claude's browser's.
fn named(name: &str, tool: &ToolCall, args: &Map<String, Value>) -> Option<Kind> {
    use ToolFamily as F;
    use ToolIntent as I;
    let arg = |key: &str| {
        let text = match args.get(key)? {
            Value::Array(items) => items.iter().find_map(Value::as_str)?,
            value => value.as_str()?,
        };
        let text = text.trim().trim_start_matches('@');
        (!text.is_empty()).then(|| text.to_owned())
    };
    let agent = || {
        let text = match agent_arg_value(args)? {
            Value::Array(items) => items.iter().find_map(Value::as_str)?,
            value => value.as_str()?,
        };
        let text = text.trim().trim_start_matches('@');
        (!text.is_empty()).then(|| text.to_owned())
    };
    let (family, intent, subject) = match name {
        "Bash" | "PowerShell" => return Some(command(tool)),
        "WebSearch" | "search_web" => (F::Web, I::Search, arg("query")),
        "WebFetch" => (F::Web, I::Fetch, None),
        "Write" | "write_file" => (F::Files, I::Write, None),
        "Glob" | "Grep" => {
            return Some(Kind {
                family: F::Files,
                intent: I::Search,
                subject: arg("pattern"),
                within: arg("path").filter(|path| !matches!(path.as_str(), "." | "./")),
            })
        }
        "ExitPlanMode" | "EnterPlanMode" => (F::Other, I::Mode, None),
        "agent_send" | "agent_teammate" | "SendMessage" => (F::Agents, I::Message, agent()),
        "send_message" => (F::Agents, I::Message, arg("Recipient")),
        "agent_spawn" => (F::Agents, I::Start, arg("name")),
        "Agent" | "Task" => (F::Agents, I::Start, arg("subagent_type")),
        "invoke_subagent" => (F::Agents, I::Start, arg("Role").or_else(|| arg("TypeName"))),
        "define_subagent" => (F::Agents, I::Edit, arg("Name")),
        "manage_subagents" => match arg("Action").as_deref() {
            Some("kill" | "kill_all") => (F::Agents, I::Stop, None),
            _ => (F::Agents, I::Read, None),
        },
        "swarm" => match arg("action").as_deref() {
            Some("add") => (F::Agents, I::Start, arg("name")),
            Some("kill") => (F::Agents, I::Stop, arg("name")),
            Some("status" | "models") => (F::Agents, I::Read, None),
            _ => (F::Agents, I::Edit, arg("name")),
        },
        "agent_close" | "agent_stop" => (F::Agents, I::Stop, agent()),
        "agent_account" => (F::Agents, I::Move, agent()),
        "agent_hire" => (F::Agents, I::Edit, agent()),
        "agent_read" | "agent_list" | "agent_sessions" | "ListAgents" => {
            (F::Agents, I::Read, agent())
        }
        "agent_wait" => (F::Waiting, I::Wait, agent()),
        "events_wait" | "Monitor" | "ScheduleWakeup" | "schedule" | "process_read"
        | "task_read" | "BashOutput" | "TaskOutput" => (F::Waiting, I::Wait, None),
        "manage_task" => match arg("Action").as_deref() {
            Some("kill") => (F::Shell, I::Stop, None),
            Some("status") => (F::Waiting, I::Wait, None),
            Some("list") => (F::Shell, I::List, None),
            _ => (F::Shell, I::Run, None),
        },
        "process_start" | "process_restart" | "task_start" | "task_restart" => {
            (F::Shell, I::Start, arg("label").or_else(|| arg("name")))
        }
        "process_stop" | "task_stop" | "TaskStop" | "KillShell" => (F::Shell, I::Stop, None),
        "git_commit" => (F::Git, I::Commit, None),
        "who_wrote" | "why" => (F::Git, I::Query, None),
        "browser_navigate" | "navigate" | "preview_start" => (F::Browser, I::Open, None),
        "browser_click" | "browser_drive" | "browser_drag" | "browser_scroll" | "computer" => {
            (F::Browser, I::Click, None)
        }
        "browser_type" | "browser_press" | "browser_upload" | "form_input" => {
            (F::Browser, I::Type, None)
        }
        "browser_screenshot" | "browser_record" | "browser_annotate" => (F::Browser, I::Look, None),
        "browser_wait" => (F::Browser, I::Wait, None),
        "browser_state"
        | "browser_find"
        | "browser_evaluate"
        | "browser_console"
        | "browser_network"
        | "find"
        | "read_page"
        | "get_page_text"
        | "javascript_tool"
        | "read_console_messages"
        | "read_network_requests"
        | "preview_logs" => (F::Browser, I::Read, None),
        "browser_viewport" | "browser_close_tab" | "browser_dialog" | "browser_batch"
        | "browser_handoff" | "resize_window" | "preview_stop" => (F::Browser, I::Use, None),
        "task_add" | "task_claim" | "task_update" => (F::Trackers, I::Edit, None),
        "task_list" => (F::Trackers, I::Read, None),
        "memory_add" | "memory_update" | "decide" => (F::Other, I::Edit, None),
        "memory_list" => (F::Other, I::Read, None),
        "sim_tap" | "sim_swipe" | "sim_button" | "sim_touch_path" | "sim_touch2_path" => {
            (F::Simulator, I::Click, None)
        }
        "sim_type" => (F::Simulator, I::Type, None),
        "sim_screenshot" => (F::Simulator, I::Look, None),
        "sim_state" | "sim_logs" | "sim_devices" => (F::Simulator, I::Read, None),
        "sim_launch" | "sim_open_url" | "sim_install" | "sim_attach" => {
            (F::Simulator, I::Open, None)
        }
        "sim_detach" | "sim_terminate" | "sim_uninstall" | "sim_rotate" => {
            (F::Simulator, I::Use, None)
        }
        _ => {
            let (prefix, _) = name.split_once('_')?;
            let family = match prefix {
                "bitbucket" | "forgejo" | "github" | "gitlab" => F::Git,
                "signoz" | "aws" | "rundeck" | "vercel" | "cloudflare" | "db" | "app" => F::Ops,
                "jira" | "board" | "linear" => F::Trackers,
                _ => return None,
            };
            (family, service_intent(name), None)
        }
    };
    Some(Kind {
        family,
        intent,
        subject,
        within: None,
    })
}

/// The family of a call to another MCP server, by the service it reaches.
fn service(server: &str, name: &str) -> ToolFamily {
    let said = format!("{server} {name}").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if has(&["browser", "chrome", "playwright", "puppeteer"]) {
        ToolFamily::Browser
    } else if has(&["github", "gitlab", "bitbucket", "forgejo", "gitea"]) {
        ToolFamily::Git
    } else if has(&["jira", "atlassian", "linear", "confluence"]) {
        ToolFamily::Trackers
    } else if has(&[
        "sentry",
        "datadog",
        "grafana",
        "vercel",
        "cloudflare",
        "aws",
        "postgres",
        "supabase",
    ]) {
        ToolFamily::Ops
    } else {
        ToolFamily::Other
    }
}

/// What a service's tool did, by the words its name starts with.
fn service_intent(name: &str) -> ToolIntent {
    let name = name.to_lowercase();
    let first = name
        .split(['_', '-'])
        .find(|word| {
            !matches!(
                *word,
                "bitbucket"
                    | "cloudflare"
                    | "github"
                    | "jira"
                    | "board"
                    | "signoz"
                    | "aws"
                    | "rundeck"
                    | "vercel"
                    | "db"
                    | "app"
            )
        })
        .unwrap_or(&name);
    let starts = |words: &[&str]| words.iter().any(|word| first.starts_with(word));
    if name.ends_with("_list")
        || starts(&[
            "get",
            "list",
            "search",
            "read",
            "query",
            "find",
            "fetch",
            "logs",
            "traces",
            "issue",
            "pull",
            "pipeline",
            "step",
            "execution",
            "metrics",
            "services",
            "fields",
            "dashboards",
            "describe",
            "tables",
            "databases",
            "identity",
            "profiles",
            "cost",
            "projects",
            "deployment",
            "domains",
            "env",
            "comments",
            "console",
            "jobs",
            "plan",
            "target",
            "task",
            "ec2",
            "ecs",
            "accounts",
            "zones",
            "workers",
            "pages",
        ])
    {
        ToolIntent::Query
    } else {
        ToolIntent::Use
    }
}

/// A shell command by what it does: reading, searching, listing, testing, building, git.
pub(super) fn command(tool: &ToolCall) -> Kind {
    let typed = typed_command(tool);
    let (intent, subject) = typed
        .as_deref()
        .map_or((ToolIntent::Run, None), command_intent);
    Kind {
        family: ToolFamily::Shell,
        intent,
        subject,
        within: typed.as_deref().and_then(command_within),
    }
}

pub(super) fn typed_command(tool: &ToolCall) -> Option<String> {
    let input = tool.raw_input.as_ref().and_then(Value::as_object);
    match input.and_then(|input| input.get("command")) {
        Some(Value::String(command)) => Some(command.clone()),
        Some(Value::Array(words)) => {
            let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
            match words.as_slice() {
                [shell, flag, script, ..]
                    if shell.ends_with("sh") && flag.starts_with('-') && flag.contains('c') =>
                {
                    Some((*script).to_owned())
                }
                words => Some(words.join(" ")),
            }
        }
        _ => Some(tool.title.clone()).filter(|title| !title.trim().is_empty()),
    }
}

/// The step of a command that does its work: its first that is not a `cd` or a setting, up to
/// any pipe.
fn first_step(command: &str) -> Option<Vec<String>> {
    let line = command.lines().next().unwrap_or_default();
    line.split("&&")
        .flat_map(|part| part.split(';'))
        .flat_map(|part| part.split("||"))
        .map(|step| step.split('|').next().unwrap_or_default())
        .map(words)
        .map(|words| without_prefixes(&words))
        .find(|words| {
            words.first().is_some_and(|first| {
                !matches!(
                    first.as_str(),
                    "cd" | "export" | "set" | "source" | "." | "pushd"
                )
            })
        })
}

/// Where a search command looked, when it says.
pub(super) fn command_within(command: &str) -> Option<String> {
    let step = first_step(command)?;
    let (program, args) = step.split_first()?;
    let program = program.rsplit('/').next().unwrap_or_default();
    let positional: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    let place = match program {
        "grep" | "rg" | "ag" | "ack" | "egrep" | "fgrep" => {
            positional.get(1..).and_then(|rest| rest.last()).copied()
        }
        "find" | "fd" => positional.first().copied(),
        "git" if positional.first() == Some(&"grep") => {
            positional.get(2..).and_then(|rest| rest.last()).copied()
        }
        _ => None,
    }?;
    (!matches!(place, "." | "./")).then(|| place.to_owned())
}

/// What a command does, read from its first step that is not a `cd` or a setting, and what
/// it reads, searches for or lists.
pub(super) fn command_intent(command: &str) -> (ToolIntent, Option<String>) {
    let step = first_step(command).unwrap_or_default();
    let Some((program, args)) = step.split_first() else {
        return (ToolIntent::Run, None);
    };
    let program = program.rsplit('/').next().unwrap_or_default();
    let positional: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    let sub = positional.first().copied().unwrap_or_default();
    let file = |at_least: usize| {
        (positional.len() >= at_least)
            .then(|| positional.last().map(|path| basename(path).to_owned()))
            .flatten()
    };
    match program {
        "cat" | "head" | "tail" | "less" | "more" | "bat" | "nl" | "wc" | "xxd" | "hexdump"
        | "file" => (ToolIntent::Read, file(1)),
        "sed" | "awk" => (ToolIntent::Read, file(2)),
        "grep" | "rg" | "ag" | "ack" | "egrep" | "fgrep" => (
            ToolIntent::Search,
            positional.first().map(|pattern| (*pattern).to_owned()),
        ),
        "find" | "fd" => {
            let named = args
                .iter()
                .position(|arg| matches!(arg.as_str(), "-name" | "-iname" | "-path"))
                .and_then(|at| args.get(at + 1))
                .cloned();
            (
                ToolIntent::Search,
                named.or_else(|| positional.first().map(|path| (*path).to_owned())),
            )
        }
        "ls" | "tree" | "eza" | "exa" => (
            ToolIntent::List,
            Some(positional.last().map_or(".", |path| *path).to_owned()),
        ),
        "git" => match sub {
            "grep" => (
                ToolIntent::Search,
                positional.get(1).map(|pattern| (*pattern).to_owned()),
            ),
            "show" | "cat-file" => (ToolIntent::Read, None),
            "commit" => (ToolIntent::Commit, None),
            _ => (ToolIntent::Git, None),
        },
        "pytest" | "vitest" | "jest" | "mocha" | "playwright" | "nextest" => {
            (ToolIntent::Test, None)
        }
        "tsc" | "eslint" | "prettier" | "biome" | "clippy" | "swiftlint" | "rustfmt" | "ruff"
        | "mypy" | "make" | "ninja" | "gradle" | "xcodebuild" => {
            let testing = positional.iter().any(|arg| arg.contains("test"));
            (
                if testing {
                    ToolIntent::Test
                } else {
                    ToolIntent::Build
                },
                None,
            )
        }
        "cargo" | "go" | "swift" | "dotnet" | "mvn" | "zig" => match sub {
            "test" | "nextest" => (ToolIntent::Test, None),
            "build" | "check" | "clippy" | "fmt" | "vet" | "lint" | "doc" => {
                (ToolIntent::Build, None)
            }
            _ => (ToolIntent::Run, None),
        },
        "pnpm" | "npm" | "yarn" | "bun" | "npx" | "bunx" | "deno" => {
            let script = match sub {
                "run" | "exec" | "x" | "dlx" => positional.get(1).copied().unwrap_or_default(),
                script => script,
            };
            if script.starts_with("test") || matches!(script, "vitest" | "jest" | "playwright") {
                (ToolIntent::Test, None)
            } else if [
                "build",
                "check",
                "lint",
                "typecheck",
                "tsc",
                "format",
                "fmt",
            ]
            .iter()
            .any(|word| script.starts_with(word))
            {
                (ToolIntent::Build, None)
            } else {
                (ToolIntent::Run, None)
            }
        }
        _ => (ToolIntent::Run, None),
    }
}

/// A command's row in what it did: the verb, its icon, what it acted on and anything quieter.
pub(super) struct Said {
    pub verb: &'static str,
    pub icon: &'static str,
    pub target: String,
    pub detail: Option<String>,
}

/// Flags of test and build tools that take the next word as their value.
const VALUED_FLAGS: &[&str] = &[
    "-p",
    "--package",
    "-F",
    "--filter",
    "--features",
    "--target",
    "-j",
    "--jobs",
    "--manifest-path",
    "-C",
    "--bin",
    "--test",
    "--example",
    "--profile",
    "--config",
    "-k",
];

/// A command in the words of what it does, when it does one of the things a row names:
/// searching, reading, listing, testing, building or git. A plain command stays as typed.
pub(super) fn said(command: &str) -> Option<Said> {
    let step = first_step(command)?;
    let (program, args) = step.split_first()?;
    let program = program.rsplit('/').next().unwrap_or_default();
    let positional: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    let said = |verb, icon, target: Option<String>, detail: Option<String>| {
        let target = target.filter(|target| !target.is_empty())?;
        Some(Said {
            verb,
            icon,
            target,
            detail: detail.filter(|detail| !detail.is_empty()),
        })
    };
    if program == "git" {
        let sub = positional.first().copied().unwrap_or_default();
        let rest = || positional.get(1..).unwrap_or_default().join(" ");
        return match sub {
            "push" => said(
                "push",
                "push",
                Some(rest())
                    .filter(|rest| !rest.is_empty())
                    .or(Some("upstream".into())),
                None,
            ),
            "commit" => {
                let message = args
                    .iter()
                    .position(|arg| matches!(arg.as_str(), "-m" | "--message"))
                    .and_then(|at| args.get(at + 1))
                    .map(|message| message.lines().next().unwrap_or_default().to_owned());
                said(
                    "commit",
                    "commit",
                    message.or(Some("staged changes".into())),
                    None,
                )
            }
            "grep" => None,
            _ => said("git", "git", Some(args.join(" ")), None),
        };
    }
    let (intent, subject) = command_intent(command);
    match intent {
        ToolIntent::Search => said("search", "search", subject, command_within(command)),
        ToolIntent::Read => said(
            "read",
            "file",
            subject,
            read_lines(program, &positional, args),
        ),
        ToolIntent::List => said("list", "folder", subject.filter(|place| place != "."), None),
        ToolIntent::Test | ToolIntent::Build => {
            let (verb, icon) = match intent {
                ToolIntent::Test => ("test", "flask"),
                _ => ("build", "cube"),
            };
            let (target, detail) = built(program, args, verb);
            said(verb, icon, Some(target), detail)
        }
        _ => None,
    }
}

/// The lines a read command printed: `sed -n 10,20p` as `10-20`, `head -n 40` as `first 40`.
fn read_lines(program: &str, positional: &[&str], args: &[String]) -> Option<String> {
    match program {
        "sed" => {
            let range = positional.first()?.strip_suffix('p')?;
            let (from, to) = range.split_once(',').unwrap_or((range, range));
            let number =
                |text: &str| text.bytes().all(|byte| byte.is_ascii_digit()) && !text.is_empty();
            (number(from) && number(to)).then(|| format!("{from}-{to}"))
        }
        "head" | "tail" => {
            let count = args
                .iter()
                .position(|arg| arg == "-n")
                .and_then(|at| args.get(at + 1))
                .map(|count| count.trim_start_matches('+').to_owned())
                .or_else(|| {
                    args.iter()
                        .find_map(|arg| arg.strip_prefix('-'))
                        .filter(|count| count.bytes().all(|byte| byte.is_ascii_digit()))
                        .map(str::to_owned)
                })?;
            let end = if program == "head" { "first" } else { "last" };
            Some(format!("{end} {count}"))
        }
        _ => None,
    }
}

/// What a test or build ran on: the package it names, else the tool and its script, with the
/// rest of what it was given after.
fn built(program: &str, args: &[String], verb: &str) -> (String, Option<String>) {
    let mut package = None;
    let mut rest = Vec::new();
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "--" => break,
            "-p" | "--package" | "-F" | "--filter" => package = words.next(),
            flag if VALUED_FLAGS.contains(&flag) => {
                words.next();
            }
            flag if flag.starts_with('-') => {}
            word => rest.push(word),
        }
    }
    let scripted = matches!(
        program,
        "cargo"
            | "go"
            | "swift"
            | "dotnet"
            | "mvn"
            | "zig"
            | "make"
            | "pnpm"
            | "npm"
            | "yarn"
            | "bun"
            | "npx"
            | "bunx"
            | "deno"
    );
    if scripted && matches!(rest.first(), Some(&("run" | "exec" | "x" | "dlx"))) {
        rest.remove(0);
    }
    let script = if scripted && !rest.is_empty() {
        Some(rest.remove(0))
    } else {
        None
    };
    let target = match (package, script) {
        (Some(package), _) => package.to_owned(),
        (None, Some(script)) if script != verb => format!("{program} {script}"),
        (None, _) => program.to_owned(),
    };
    let detail = (!rest.is_empty()).then(|| rest.join(" "));
    (target, detail)
}

/// A step's words, with quotes taken off.
fn words(step: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in step.chars() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            (None, c) => word.push(c),
        }
    }
    if started || !word.is_empty() {
        words.push(word);
    }
    words
}

/// A step without what only sets it up: `env`, `time`, `sudo`, `VAR=value`, `timeout 60`.
fn without_prefixes(words: &[String]) -> Vec<String> {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let setting = word.contains('=') && !word.starts_with('-') && !word.starts_with('=');
        match word.as_str() {
            "env" | "time" | "sudo" | "command" | "exec" | "nice" | "nohup" => at += 1,
            "timeout" | "gtimeout" => at += 2,
            _ if setting => at += 1,
            _ => break,
        }
    }
    words.iter().skip(at).cloned().collect()
}

fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

fn is_picture(path: &str) -> bool {
    let path = path.split(':').next().unwrap_or(path);
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| PICTURES.contains(&ext.to_lowercase().as_str()))
}
