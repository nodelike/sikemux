//! What kind of tool a call is and what it did, which a run of calls is counted and
//! worded by: a shell command by what the command does, our tools by their name, an MCP
//! server's by the service it reaches.

use serde_json::{Map, Value};
use sikemux_view::chat::{ToolAction, ToolCall, ToolFamily, ToolIntent};

use super::row::{agent_arg_value, tool_name};
use super::servers;
use super::tools::{proxied_mcp_target, sikemux_tool_name, sikemux_tool_of};

/// Calls the reader never needs to see as calls: they show as themselves, or only load
/// what the agent goes on to use.
const HOUSEKEEPING: &[&str] = &[
    "ToolSearch",
    "Skill",
    "skill",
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
    full_input: Option<&Value>,
) -> Kind {
    let called = sikemux_tool_of(&tool.title, tool.raw_input.as_ref(), args);
    let is_ours_spec = |candidate: &str| {
        super::tool_rows::SPECS
            .iter()
            .any(|(spec_name, spec)| spec.plugin.is_none() && *spec_name == candidate)
    };
    let ours = (sikemux_tool_name(&tool.title) != tool.title.trim()
        || proxied_mcp_target(tool.raw_input.as_ref())
            .is_some_and(|(srv, _)| srv == "sikemux-tools")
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
    if let Some(kind) = named(name, tool, args, full_input) {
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
        ToolAction::Execute => command(tool, full_input),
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
fn named(
    name: &str,
    tool: &ToolCall,
    args: &Map<String, Value>,
    full_input: Option<&Value>,
) -> Option<Kind> {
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
        "Bash" | "PowerShell" => return Some(command(tool, full_input)),
        "WebSearch" | "search_web" | "websearch" => (F::Web, I::Search, arg("query")),
        "WebFetch" | "webfetch" => (F::Web, I::Fetch, None),
        "Write" | "write_file" | "write" => (F::Files, I::Write, None),
        "Glob" | "Grep" => {
            return Some(Kind {
                family: F::Files,
                intent: I::Search,
                subject: arg("pattern"),
                within: arg("path").filter(|path| !matches!(path.as_str(), "." | "./")),
            })
        }
        "ExitPlanMode" | "EnterPlanMode" => (F::Other, I::Mode, None),
        "message" | "worker_steer" | "agent_send" | "agent_teammate" | "SendMessage" => {
            (F::Agents, I::Message, agent())
        }
        "send_message" => (F::Agents, I::Message, arg("Recipient")),
        "worker_spawn" | "agent_spawn" => (F::Agents, I::Start, arg("name")),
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
        "worker_close" | "worker_stop" | "agent_close" | "agent_stop" => {
            (F::Agents, I::Stop, agent())
        }
        "worker_account" | "agent_account" => (F::Agents, I::Move, agent()),
        "worker_hire" | "agent_hire" => (F::Agents, I::Edit, agent()),
        "worker_read" | "worker_list" | "worker_sessions" | "agent_read" | "agent_list"
        | "agent_sessions" | "ListAgents" => (F::Agents, I::Read, agent()),
        "wait_on" | "agent_wait" => (F::Waiting, I::Wait, agent()),
        "wait_schedule" | "wait_list" | "wait_cancel" | "wait_barrier" | "events_wait"
        | "Monitor" | "ScheduleWakeup" | "schedule" | "process_read" | "task_read"
        | "BashOutput" | "TaskOutput" => (F::Waiting, I::Wait, None),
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
        "work_create" | "work_claim" | "work_update" | "work_close" | "task_add" | "task_claim"
        | "task_update" => (F::Trackers, I::Edit, None),
        "work_read" | "task_list" => (F::Trackers, I::Read, None),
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
pub(super) fn command(tool: &ToolCall, full_input: Option<&Value>) -> Kind {
    let typed = typed_command(tool, full_input);
    let selected = typed.as_deref().and_then(primary_step);
    let (intent, subject) = selected
        .as_ref()
        .map_or((ToolIntent::Run, None), |selected| {
            step_intent(&selected.step.words)
        });
    let within = selected
        .as_ref()
        .and_then(|selected| step_within(&selected.step.words));
    Kind {
        family: ToolFamily::Shell,
        intent,
        subject,
        within,
    }
}

pub(super) fn typed_command(tool: &ToolCall, full_input: Option<&Value>) -> Option<String> {
    let input = full_input
        .or(tool.raw_input.as_ref())
        .and_then(Value::as_object);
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum StepPriority {
    Setup,
    Trivial,
    Inspect,
    General,
    Primary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    SingleQuote,
    DoubleQuote,
    DollarParen,
    Paren,
    Brace,
    Backtick,
}

struct Token {
    value: String,
    raw: String,
}

struct Step {
    words: Vec<String>,
    display: String,
    priority: StepPriority,
}

struct SelectedStep {
    step: Step,
    compound: bool,
    others: usize,
}

/// The step of a command that does its main work: long-running build, test, lint or git
/// actions win over setup and quick inspection steps in compound chains.
fn primary_step(command: &str) -> Option<SelectedStep> {
    let mut steps = Vec::new();
    collect_steps(command, 0, &mut steps);
    let compound = steps.len() > 1;
    let best_idx = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.priority > StepPriority::Setup && !step.words.is_empty())
        .fold(
            None::<(usize, StepPriority)>,
            |best, (idx, step)| match best {
                Some((_, best_prio)) if best_prio >= step.priority => best,
                _ => Some((idx, step.priority)),
            },
        )
        .map(|(idx, _)| idx)?;
    let others = steps
        .iter()
        .enumerate()
        .filter(|&(idx, step)| idx != best_idx && step.priority >= StepPriority::Inspect)
        .count();
    let step = steps.swap_remove(best_idx);
    Some(SelectedStep {
        step,
        compound,
        others,
    })
}

fn collect_steps(command: &str, depth: usize, out: &mut Vec<Step>) {
    const MAX_GROUP_DEPTH: usize = 8;
    for segment in split_list(command) {
        let stages = split_pipeline(&segment);
        if stages.len() == 1 && depth < MAX_GROUP_DEPTH {
            if let Some(inner) = stages.first().and_then(|stage| unwrap_group(stage)) {
                collect_steps(inner, depth + 1, out);
                continue;
            }
        }
        if let Some(step) = best_pipeline_step(&stages, depth) {
            out.push(step);
        }
    }
}

fn best_pipeline_step(stages: &[String], depth: usize) -> Option<Step> {
    const MAX_GROUP_DEPTH: usize = 8;
    let mut best: Option<Step> = None;
    for stage in stages {
        let candidate = if depth < MAX_GROUP_DEPTH {
            if let Some(inner) = unwrap_group(stage) {
                let mut inner_steps = Vec::new();
                collect_steps(inner, depth + 1, &mut inner_steps);
                inner_steps
                    .into_iter()
                    .fold(None::<Step>, |acc, step| match &acc {
                        Some(best) if best.priority >= step.priority => acc,
                        _ => Some(step),
                    })
            } else {
                parse_stage(stage)
            }
        } else {
            parse_stage(stage)
        };
        if let Some(step) = candidate {
            let take = match &best {
                None => true,
                Some(current) => step.priority > current.priority,
            };
            if take {
                best = Some(step);
            }
        }
    }
    best
}

fn parse_stage(stage: &str) -> Option<Step> {
    let tokens = tokenize_stage(stage);
    if tokens.is_empty() {
        return None;
    }
    let trimmed = without_prefixes(&tokens);
    let words: Vec<String> = trimmed.iter().map(|token| token.value.clone()).collect();
    let display = trimmed
        .iter()
        .map(|token| token.raw.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let priority = step_priority(&words);
    Some(Step {
        words,
        display,
        priority,
    })
}

/// Splits a shell script on top-level `&&`, `||`, `;`, `&`, and newlines while respecting
/// quotes, escapes, `$(...)`, backticks, subshells, brace groups, comments, and heredocs.
fn split_list(command: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = command.char_indices().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut token_start = true;
    let mut prev_char: Option<char> = None;
    let mut i = 0;

    let flush = |current: &mut String,
                 out: &mut Vec<String>,
                 token_start: &mut bool,
                 prev_char: &mut Option<char>| {
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
        current.clear();
        *token_start = true;
        *prev_char = None;
    };

    while let Some(&(_, c)) = chars.get(i) {
        let next = chars.get(i + 1).map(|&(_, ch)| ch);
        let top = stack.last().copied();

        if top == Some(Frame::SingleQuote) {
            current.push(c);
            if c == '\'' {
                stack.pop();
            }
            token_start = false;
            prev_char = Some(c);
            i += 1;
            continue;
        }

        if c == '\\' {
            if next == Some('\n') {
                i += 2;
                continue;
            }
            if next == Some('\r') && chars.get(i + 2).map(|&(_, ch)| ch) == Some('\n') {
                i += 3;
                continue;
            }
            current.push(c);
            if let Some(escaped) = next {
                current.push(escaped);
                prev_char = Some(escaped);
                i += 2;
            } else {
                prev_char = Some('\\');
                i += 1;
            }
            token_start = false;
            continue;
        }

        if top == Some(Frame::DoubleQuote) {
            if c == '"' {
                stack.pop();
                current.push(c);
                token_start = false;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            if c == '$' && next == Some('(') {
                stack.push(Frame::DollarParen);
                current.push('$');
                current.push('(');
                token_start = true;
                prev_char = Some('(');
                i += 2;
                continue;
            }
            if c == '`' {
                stack.push(Frame::Backtick);
                current.push(c);
                token_start = true;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            current.push(c);
            token_start = false;
            prev_char = Some(c);
            i += 1;
            continue;
        }

        if top == Some(Frame::Backtick) {
            if c == '`' {
                stack.pop();
            }
            current.push(c);
            token_start = false;
            prev_char = Some(c);
            i += 1;
            continue;
        }

        if c == '#' && token_start {
            while chars.get(i).is_some_and(|&(_, ch)| ch != '\n') {
                i += 1;
            }
            continue;
        }

        match c {
            '\'' => {
                stack.push(Frame::SingleQuote);
                current.push(c);
                token_start = false;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            '"' => {
                stack.push(Frame::DoubleQuote);
                current.push(c);
                token_start = false;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            '`' => {
                stack.push(Frame::Backtick);
                current.push(c);
                token_start = true;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            '$' if next == Some('(') => {
                stack.push(Frame::DollarParen);
                current.push('$');
                current.push('(');
                token_start = true;
                prev_char = Some('(');
                i += 2;
                continue;
            }
            '(' => {
                stack.push(Frame::Paren);
                current.push(c);
                token_start = true;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            ')' => {
                if matches!(top, Some(Frame::DollarParen | Frame::Paren)) {
                    stack.pop();
                }
                current.push(c);
                token_start = false;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            '{' if token_start && next.is_some_and(|ch| ch.is_whitespace()) => {
                stack.push(Frame::Brace);
                current.push(c);
                token_start = true;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            '}' if top == Some(Frame::Brace) && token_start => {
                stack.pop();
                current.push(c);
                token_start = false;
                prev_char = Some(c);
                i += 1;
                continue;
            }
            _ => {}
        }

        if stack.is_empty() {
            if c == '<' && next == Some('<') && chars.get(i + 2).map(|&(_, ch)| ch) != Some('<') {
                current.push('<');
                current.push('<');
                i += 2;
                let strip_tabs = if chars.get(i).map(|&(_, ch)| ch) == Some('-') {
                    current.push('-');
                    i += 1;
                    true
                } else {
                    false
                };
                while let Some(&(_, ch)) = chars.get(i) {
                    if !matches!(ch, ' ' | '\t') {
                        break;
                    }
                    current.push(ch);
                    i += 1;
                }
                let mut delim = String::new();
                let mut delim_quote: Option<char> = None;
                while let Some(&(_, ch)) = chars.get(i) {
                    match (delim_quote, ch) {
                        (Some(open), ch) if ch == open => {
                            current.push(ch);
                            delim_quote = None;
                            i += 1;
                        }
                        (Some(_), ch) => {
                            current.push(ch);
                            delim.push(ch);
                            i += 1;
                        }
                        (None, '\'' | '"') => {
                            current.push(ch);
                            delim_quote = Some(ch);
                            i += 1;
                        }
                        (None, '\\') => {
                            current.push('\\');
                            if let Some(&(_, esc)) = chars.get(i + 1) {
                                current.push(esc);
                                delim.push(esc);
                                i += 2;
                            } else {
                                i += 1;
                            }
                        }
                        (None, ch)
                            if ch.is_whitespace() || matches!(ch, ';' | '&' | '|' | '<' | '>') =>
                        {
                            break;
                        }
                        (None, ch) => {
                            current.push(ch);
                            delim.push(ch);
                            i += 1;
                        }
                    }
                }
                if !delim.is_empty() {
                    heredocs.push((delim, strip_tabs));
                }
                token_start = false;
                prev_char = None;
                continue;
            }

            match c {
                ';' => {
                    flush(&mut current, &mut out, &mut token_start, &mut prev_char);
                    i += 1;
                    continue;
                }
                '\n' => {
                    flush(&mut current, &mut out, &mut token_start, &mut prev_char);
                    i += 1;
                    for (delim, strip_tabs) in heredocs.drain(..) {
                        while let Some(&(line_start, _)) = chars.get(i) {
                            while chars.get(i).is_some_and(|&(_, ch)| ch != '\n') {
                                i += 1;
                            }
                            let line_end = chars.get(i).map_or(command.len(), |&(pos, _)| pos);
                            if i < chars.len() {
                                i += 1;
                            }
                            let line = command
                                .get(line_start..line_end)
                                .unwrap_or_default()
                                .trim_end_matches('\r');
                            let check = if strip_tabs {
                                line.trim_start_matches('\t')
                            } else {
                                line
                            };
                            if check == delim {
                                break;
                            }
                        }
                    }
                    continue;
                }
                '&' if next == Some('&') => {
                    flush(&mut current, &mut out, &mut token_start, &mut prev_char);
                    i += 2;
                    continue;
                }
                '&' if next != Some('>') && !matches!(prev_char, Some('>' | '<' | '|')) => {
                    flush(&mut current, &mut out, &mut token_start, &mut prev_char);
                    i += 1;
                    continue;
                }
                '|' if next == Some('|') => {
                    flush(&mut current, &mut out, &mut token_start, &mut prev_char);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        current.push(c);
        token_start = c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')');
        prev_char = Some(c);
        i += 1;
    }

    flush(&mut current, &mut out, &mut token_start, &mut prev_char);
    out
}

/// Splits one shell list segment into pipeline stages on top-level `|` or `|&`.
fn split_pipeline(segment: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = segment.char_indices().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut token_start = true;
    let mut prev_char: Option<char> = None;
    let mut i = 0;

    while let Some(&(_, c)) = chars.get(i) {
        let next = chars.get(i + 1).map(|&(_, ch)| ch);
        let top = stack.last().copied();

        if top == Some(Frame::SingleQuote) {
            current.push(c);
            if c == '\'' {
                stack.pop();
            }
            token_start = false;
            prev_char = Some(c);
            i += 1;
            continue;
        }
        if c == '\\' {
            current.push(c);
            if let Some(escaped) = next {
                current.push(escaped);
                prev_char = Some(escaped);
                i += 2;
            } else {
                prev_char = Some('\\');
                i += 1;
            }
            token_start = false;
            continue;
        }
        if top == Some(Frame::DoubleQuote) {
            if c == '"' {
                stack.pop();
            } else if c == '$' && next == Some('(') {
                stack.push(Frame::DollarParen);
                current.push('$');
                current.push('(');
                token_start = true;
                prev_char = Some('(');
                i += 2;
                continue;
            } else if c == '`' {
                stack.push(Frame::Backtick);
            }
            current.push(c);
            token_start = false;
            prev_char = Some(c);
            i += 1;
            continue;
        }
        if top == Some(Frame::Backtick) {
            if c == '`' {
                stack.pop();
            }
            current.push(c);
            token_start = false;
            prev_char = Some(c);
            i += 1;
            continue;
        }

        match c {
            '\'' => stack.push(Frame::SingleQuote),
            '"' => stack.push(Frame::DoubleQuote),
            '`' => stack.push(Frame::Backtick),
            '$' if next == Some('(') => {
                stack.push(Frame::DollarParen);
                current.push('$');
                current.push('(');
                token_start = true;
                prev_char = Some('(');
                i += 2;
                continue;
            }
            '(' => stack.push(Frame::Paren),
            ')' if matches!(top, Some(Frame::DollarParen | Frame::Paren)) => {
                stack.pop();
            }
            '{' if token_start && next.is_some_and(|ch| ch.is_whitespace()) => {
                stack.push(Frame::Brace);
            }
            '}' if top == Some(Frame::Brace) && token_start => {
                stack.pop();
            }
            '|' if stack.is_empty() && prev_char != Some('>') && next != Some('|') => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                current.clear();
                token_start = true;
                prev_char = None;
                i += if next == Some('&') { 2 } else { 1 };
                continue;
            }
            _ => {}
        }

        current.push(c);
        token_start = c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')');
        prev_char = Some(c);
        i += 1;
    }

    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

/// Unwraps a top-level subshell `(...)` or brace group `{ ... }` (with optional trailing
/// redirections) so its inner steps can be ranked.
fn unwrap_group(stage: &str) -> Option<&str> {
    let trimmed = stage.trim();
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    let (_, first) = *chars.first()?;
    let (open_frame, close_char) = match first {
        '(' => {
            if trimmed.starts_with("((") {
                return None;
            }
            (Frame::Paren, ')')
        }
        '{' if chars.get(1).is_some_and(|&(_, ch)| ch.is_whitespace()) => (Frame::Brace, '}'),
        _ => return None,
    };

    let mut stack = vec![open_frame];
    let mut token_start = true;
    let mut i = 1;
    while let Some(&(byte_pos, c)) = chars.get(i) {
        let next = chars.get(i + 1).map(|&(_, ch)| ch);
        let top = stack.last().copied();

        if top == Some(Frame::SingleQuote) {
            if c == '\'' {
                stack.pop();
            }
            token_start = false;
            i += 1;
            continue;
        }
        if c == '\\' {
            token_start = false;
            i += if next.is_some() { 2 } else { 1 };
            continue;
        }
        if top == Some(Frame::DoubleQuote) {
            if c == '"' {
                stack.pop();
            } else if c == '$' && next == Some('(') {
                stack.push(Frame::DollarParen);
                token_start = true;
                i += 2;
                continue;
            } else if c == '`' {
                stack.push(Frame::Backtick);
            }
            token_start = false;
            i += 1;
            continue;
        }
        if top == Some(Frame::Backtick) {
            if c == '`' {
                stack.pop();
            }
            token_start = false;
            i += 1;
            continue;
        }

        match c {
            '\'' => stack.push(Frame::SingleQuote),
            '"' => stack.push(Frame::DoubleQuote),
            '`' => stack.push(Frame::Backtick),
            '$' if next == Some('(') => {
                stack.push(Frame::DollarParen);
                token_start = true;
                i += 2;
                continue;
            }
            '(' => stack.push(Frame::Paren),
            ')' if matches!(top, Some(Frame::DollarParen | Frame::Paren)) => {
                stack.pop();
            }
            '{' if token_start && next.is_some_and(|ch| ch.is_whitespace()) => {
                stack.push(Frame::Brace);
            }
            '}' if top == Some(Frame::Brace) && token_start => {
                stack.pop();
            }
            _ => {}
        }

        if stack.is_empty() && c == close_char {
            let suffix = trimmed
                .get(byte_pos + c.len_utf8()..)
                .unwrap_or_default()
                .trim();
            if suffix.is_empty() || tokenize_stage(suffix).is_empty() {
                return trimmed.get(first.len_utf8()..byte_pos).map(str::trim);
            }
            return None;
        }

        token_start = c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')');
        i += 1;
    }
    None
}

/// Tokenizes one pipeline stage into words, dropping unquoted redirections and comments while
/// keeping both unquoted values and original shell spellings.
fn tokenize_stage(stage: &str) -> Vec<Token> {
    let chars: Vec<(usize, char)> = stage.char_indices().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        while chars.get(i).is_some_and(|&(_, ch)| ch.is_whitespace()) {
            i += 1;
        }
        let Some(&(_, cur)) = chars.get(i) else {
            break;
        };
        if cur == '#' {
            break;
        }

        // Check for an unquoted redirection (`2>&1`, `>/dev/null`, `> out`, `<<'EOF'`, `&>log`).
        let mut fd_end = i;
        while chars
            .get(fd_end)
            .is_some_and(|&(_, ch)| ch.is_ascii_digit())
        {
            fd_end += 1;
        }
        let op_at = if chars
            .get(fd_end)
            .is_some_and(|&(_, ch)| matches!(ch, '<' | '>'))
        {
            Some(fd_end)
        } else if fd_end == i && cur == '&' && chars.get(i + 1).map(|&(_, ch)| ch) == Some('>') {
            Some(i)
        } else {
            None
        };

        if let Some(op_pos) = op_at {
            let op = chars.get(op_pos).map(|&(_, ch)| ch).unwrap_or_default();
            let op_next = chars.get(op_pos + 1).map(|&(_, ch)| ch);
            let op_third = chars.get(op_pos + 2).map(|&(_, ch)| ch);
            i = match (op, op_next, op_third) {
                ('&', Some('>'), Some('>')) => op_pos + 3,
                ('&', Some('>'), _) => op_pos + 2,
                ('>', Some('>' | '|' | '&'), _) => op_pos + 2,
                ('>', _, _) => op_pos + 1,
                ('<', Some('<'), Some('<' | '-')) => op_pos + 3,
                ('<', Some('<' | '&' | '>'), _) => op_pos + 2,
                ('<', _, _) => op_pos + 1,
                _ => op_pos + 1,
            };
            while chars
                .get(i)
                .is_some_and(|&(_, ch)| matches!(ch, ' ' | '\t'))
            {
                i += 1;
            }
            if chars
                .get(i)
                .is_some_and(|&(_, ch)| !matches!(ch, '<' | '>' | '#'))
            {
                let _ = read_token(&chars, &mut i);
            }
            continue;
        }

        if let Some(token) = read_token(&chars, &mut i) {
            tokens.push(token);
        }
    }

    tokens
}

fn read_token(chars: &[(usize, char)], i: &mut usize) -> Option<Token> {
    let mut value = String::new();
    let mut raw = String::new();
    let mut started = false;

    while let Some(&(_, c)) = chars.get(*i) {
        let next = chars.get(*i + 1).map(|&(_, ch)| ch);
        match c {
            c if c.is_whitespace() => break,
            '<' | '>' => break,
            '&' if next == Some('>') => break,
            '\'' => {
                started = true;
                raw.push(c);
                *i += 1;
                while let Some(&(_, ch)) = chars.get(*i) {
                    raw.push(ch);
                    *i += 1;
                    if ch == '\'' {
                        break;
                    }
                    value.push(ch);
                }
            }
            '"' => {
                started = true;
                raw.push(c);
                *i += 1;
                while let Some(&(_, ch)) = chars.get(*i) {
                    if ch == '\\' {
                        raw.push('\\');
                        if let Some(&(_, esc)) = chars.get(*i + 1) {
                            raw.push(esc);
                            if matches!(esc, '"' | '\\' | '$' | '`') {
                                value.push(esc);
                            } else {
                                value.push('\\');
                                value.push(esc);
                            }
                            *i += 2;
                        } else {
                            value.push('\\');
                            *i += 1;
                        }
                        continue;
                    }
                    raw.push(ch);
                    *i += 1;
                    if ch == '"' {
                        break;
                    }
                    value.push(ch);
                }
            }
            '\\' => {
                started = true;
                raw.push('\\');
                if let Some(&(_, esc)) = chars.get(*i + 1) {
                    raw.push(esc);
                    value.push(esc);
                    *i += 2;
                } else {
                    value.push('\\');
                    *i += 1;
                }
            }
            '$' if next == Some('(') => {
                started = true;
                let mut depth = 0usize;
                while let Some(&(_, ch)) = chars.get(*i) {
                    raw.push(ch);
                    value.push(ch);
                    *i += 1;
                    match ch {
                        '(' => depth += 1,
                        ')' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            '`' => {
                started = true;
                raw.push(c);
                value.push(c);
                *i += 1;
                while let Some(&(_, ch)) = chars.get(*i) {
                    raw.push(ch);
                    value.push(ch);
                    *i += 1;
                    if ch == '`' {
                        break;
                    }
                }
            }
            _ => {
                started = true;
                raw.push(c);
                value.push(c);
                *i += 1;
            }
        }
    }

    (started || !value.is_empty()).then_some(Token { value, raw })
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A step without what only sets it up: `env`, `time`, `sudo`, `VAR=value`, `timeout 60`,
/// or leading shell control keywords (`if`, `then`, `elif`, `else`, `do`, `!`).
fn without_prefixes(tokens: &[Token]) -> &[Token] {
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        let word = token.value.as_str();
        if is_env_assignment(word) {
            at += 1;
            continue;
        }
        match word {
            "if" | "then" | "elif" | "else" | "do" | "!" | "exec" | "nohup" => {
                at += 1;
            }
            "time" => {
                at += 1;
                while let Some(arg) = tokens.get(at) {
                    if matches!(arg.value.as_str(), "-p" | "--") {
                        at += 1;
                    } else {
                        break;
                    }
                }
            }
            "command" => {
                // `command -v foo` checks for a binary (like `which`), not a wrapper.
                if tokens
                    .get(at + 1)
                    .is_some_and(|next| matches!(next.value.as_str(), "-v" | "-V"))
                {
                    break;
                }
                at += 1;
                while let Some(arg) = tokens.get(at) {
                    if matches!(arg.value.as_str(), "-p" | "--") {
                        at += 1;
                    } else {
                        break;
                    }
                }
            }
            "env" => {
                at += 1;
                while let Some(arg) = tokens.get(at) {
                    let v = arg.value.as_str();
                    if v == "--" {
                        at += 1;
                        break;
                    }
                    if matches!(
                        v,
                        "-u" | "--unset" | "-C" | "--chdir" | "-S" | "--split-string"
                    ) {
                        at += 2;
                    } else if v.starts_with('-') || is_env_assignment(v) {
                        at += 1;
                    } else {
                        break;
                    }
                }
            }
            "nice" => {
                at += 1;
                if let Some(arg) = tokens.get(at) {
                    let v = arg.value.as_str();
                    if v == "-n" {
                        at += 2;
                    } else if v.starts_with('-') {
                        at += 1;
                    }
                }
            }
            "sudo" => {
                at += 1;
                while let Some(arg) = tokens.get(at) {
                    let v = arg.value.as_str();
                    if v == "--" {
                        at += 1;
                        break;
                    }
                    if matches!(v, "-u" | "-g" | "-C" | "-D" | "-p" | "-r" | "-t" | "-U") {
                        at += 2;
                    } else if v.starts_with('-') {
                        at += 1;
                    } else {
                        break;
                    }
                }
            }
            "timeout" | "gtimeout" => {
                at += 1;
                while let Some(arg) = tokens.get(at) {
                    let v = arg.value.as_str();
                    if v == "--" {
                        at += 1;
                        break;
                    }
                    if matches!(v, "-k" | "-s" | "--kill-after" | "--signal") {
                        at += 2;
                    } else if v.starts_with('-') {
                        at += 1;
                    } else {
                        break;
                    }
                }
                if at < tokens.len() {
                    at += 1;
                }
            }
            _ => break,
        }
    }
    tokens.get(at..).unwrap_or(&[])
}

fn is_version_or_help(args: &[String]) -> bool {
    !args.is_empty()
        && args.iter().all(|arg| {
            matches!(
                arg.as_str(),
                "--version" | "-V" | "-v" | "version" | "--help" | "-h" | "help"
            )
        })
}

/// Finds the git subcommand and its index in `args`, skipping global flags like `-C /path`.
fn git_subcommand(args: &[String]) -> Option<(usize, &str)> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let v = arg.as_str();
        if v == "--" {
            return None;
        }
        if matches!(
            v,
            "-C" | "-c"
                | "--git-dir"
                | "--work-tree"
                | "--namespace"
                | "--super-prefix"
                | "--config-env"
                | "--exec-path"
        ) {
            i += 2;
            continue;
        }
        if v.starts_with('-') {
            i += 1;
            continue;
        }
        return Some((i, v));
    }
    None
}

/// Finds the cargo subcommand, skipping leading `+toolchain` and flags.
fn cargo_subcommand(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let v = arg.as_str();
        if v == "--" {
            return None;
        }
        if matches!(v, "-C" | "--config" | "--color" | "-Z" | "--explain") {
            i += 2;
            continue;
        }
        if v.starts_with('-') || v.starts_with('+') {
            i += 1;
            continue;
        }
        return Some(v);
    }
    None
}

/// Finds the script or subcommand for JS/TS package runners, skipping flags like `-C` / `--filter`.
fn js_script(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let v = arg.as_str();
        if v == "--" {
            return None;
        }
        if matches!(
            v,
            "-C" | "--dir"
                | "--cwd"
                | "-F"
                | "--filter"
                | "--prefix"
                | "--workspace"
                | "-w"
                | "--config"
        ) {
            i += 2;
            continue;
        }
        if v.starts_with('-') {
            i += 1;
            continue;
        }
        if matches!(v, "run" | "exec" | "x" | "dlx") {
            i += 1;
            while let Some(inner) = args.get(i) {
                if inner == "--" {
                    return None;
                }
                if inner.starts_with('-') {
                    i += 1;
                } else {
                    return Some(inner.as_str());
                }
            }
            return None;
        }
        return Some(v);
    }
    None
}

fn step_priority(words: &[String]) -> StepPriority {
    let Some((program, args)) = words.split_first() else {
        return StepPriority::Setup;
    };
    let program = program.rsplit('/').next().unwrap_or_default();
    if matches!(
        program,
        "cd" | "pushd"
            | "popd"
            | "export"
            | "unset"
            | "set"
            | "shopt"
            | "source"
            | "."
            | "alias"
            | "unalias"
            | "umask"
            | "ulimit"
            | "hash"
            | "true"
            | "false"
            | ":"
            | "fi"
            | "done"
            | "esac"
            | "for"
            | "while"
            | "until"
            | "case"
            | "in"
            | "function"
            | "local"
            | "declare"
            | "typeset"
            | "readonly"
            | "shift"
            | "trap"
            | "exit"
            | "return"
            | "eval"
    ) {
        return StepPriority::Setup;
    }

    if is_version_or_help(args) {
        return StepPriority::Trivial;
    }

    if matches!(
        program,
        "echo"
            | "printf"
            | "pwd"
            | "which"
            | "whereis"
            | "type"
            | "command"
            | "whoami"
            | "id"
            | "hostname"
            | "uname"
            | "date"
            | "mkdir"
            | "touch"
            | "sleep"
            | "test"
            | "["
            | "[["
            | "basename"
            | "dirname"
            | "realpath"
            | "readlink"
            | "env"
            | "printenv"
            | "stat"
            | "du"
            | "df"
            | "nproc"
            | "sysctl"
            | "sw_vers"
            | "pgrep"
            | "ps"
            | "lsof"
            | "ss"
            | "netstat"
            | "free"
            | "uptime"
            | "clear"
            | "tput"
            | "yes"
            | "tee"
            | "column"
            | "sponge"
            | "pbcopy"
            | "wl-copy"
            | "xclip"
            | "xsel"
            | "clip"
    ) {
        return StepPriority::Trivial;
    }

    if matches!(
        program,
        "cat"
            | "head"
            | "tail"
            | "less"
            | "more"
            | "bat"
            | "nl"
            | "wc"
            | "xxd"
            | "hexdump"
            | "file"
            | "sed"
            | "awk"
            | "strings"
            | "cut"
            | "sort"
            | "uniq"
            | "tr"
            | "jq"
            | "yq"
            | "diff"
            | "cmp"
            | "comm"
            | "md5"
            | "md5sum"
            | "shasum"
            | "sha256sum"
            | "cksum"
            | "od"
            | "grep"
            | "rg"
            | "ag"
            | "ack"
            | "egrep"
            | "fgrep"
            | "find"
            | "fd"
            | "locate"
            | "ls"
            | "tree"
            | "eza"
            | "exa"
            | "ll"
            | "la"
    ) {
        return StepPriority::Inspect;
    }

    let first_pos = args
        .iter()
        .map(String::as_str)
        .find(|arg| !arg.starts_with('-'))
        .unwrap_or_default();
    let second_pos = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .nth(1)
        .unwrap_or_default();

    match program {
        "git" => match git_subcommand(args).map(|(_, sub)| sub).unwrap_or_default() {
            "status" | "rev-parse" | "branch" | "log" | "grep" | "diff" | "show" | "cat-file"
            | "ls-files" | "ls-tree" | "ls-remote" | "describe" | "tag" | "remote" | "config"
            | "rev-list" | "merge-base" | "for-each-ref" | "symbolic-ref" | "shortlog"
            | "blame" | "reflog" | "check-ignore" | "name-rev" | "count-objects"
            | "verify-commit" | "version" | "help" | "var" | "check-ref-format" | "diff-index"
            | "diff-files" | "diff-tree" => StepPriority::Inspect,
            "push" | "pull" | "rebase" | "merge" | "cherry-pick" | "commit" | "clone"
            | "bisect" | "submodule" | "gc" | "fsck" | "bundle" => StepPriority::Primary,
            _ => StepPriority::General,
        },
        "gh" => match (first_pos, second_pos) {
            ("status" | "api" | "version" | "help", _)
            | ("auth", "status" | "token")
            | ("pr", "view" | "list" | "checks" | "diff" | "status")
            | ("issue", "view" | "list" | "status")
            | ("run", "view" | "list")
            | ("repo", "view" | "list")
            | ("release", "view" | "list")
            | ("workflow", "view" | "list") => StepPriority::Inspect,
            (
                "pr",
                "merge" | "create" | "review" | "edit" | "ready" | "close" | "reopen" | "checkout",
            )
            | ("release", "create" | "upload" | "delete" | "edit")
            | ("workflow", "run")
            | ("run", "watch" | "rerun" | "cancel")
            | ("issue", "create" | "close" | "edit" | "comment") => StepPriority::Primary,
            _ => StepPriority::General,
        },
        "cargo" => match cargo_subcommand(args).unwrap_or_default() {
            "metadata" | "locate-project" | "tree" | "pkgid" | "read-manifest" | "version"
            | "help" | "search" => StepPriority::Inspect,
            "" => StepPriority::General,
            _ => StepPriority::Primary,
        },
        "pnpm" | "npm" | "yarn" | "bun" => match js_script(args).unwrap_or_default() {
            "list" | "ls" | "view" | "info" | "why" | "outdated" | "config" | "root" | "bin"
            | "help" | "version" | "whoami" => StepPriority::Inspect,
            "" => StepPriority::General,
            _ => StepPriority::Primary,
        },
        "npx" | "bunx" => StepPriority::Primary,
        "deno" => match js_script(args).unwrap_or_default() {
            "info" | "types" | "help" | "version" => StepPriority::Inspect,
            "" => StepPriority::General,
            _ => StepPriority::Primary,
        },
        "go" => match first_pos {
            "version" | "env" | "list" | "doc" | "help" => StepPriority::Inspect,
            "test" | "build" | "vet" | "run" | "generate" | "install" | "mod" | "fmt" | "tool"
            | "work" => StepPriority::Primary,
            _ => StepPriority::General,
        },
        "docker" | "podman" | "nerdctl" => match first_pos {
            "ps" | "images" | "image" | "inspect" | "logs" | "info" | "version" | "stats"
            | "network" | "volume" | "top" | "port" | "events" => StepPriority::Inspect,
            "build" | "buildx" | "compose" | "run" | "push" | "pull" | "exec" | "load" | "save"
            | "bake" => StepPriority::Primary,
            _ => StepPriority::General,
        },
        "swift" => match first_pos {
            "build" | "test" | "run" | "package" => StepPriority::Primary,
            _ => StepPriority::General,
        },
        "python" | "python3" => {
            let module = args
                .iter()
                .position(|arg| arg == "-m")
                .and_then(|at| args.get(at + 1))
                .map(String::as_str);
            if matches!(
                module,
                Some(
                    "pytest"
                        | "unittest"
                        | "mypy"
                        | "ruff"
                        | "flake8"
                        | "black"
                        | "build"
                        | "pip"
                        | "tox"
                        | "nox"
                )
            ) {
                StepPriority::Primary
            } else {
                StepPriority::General
            }
        }
        "pytest" | "vitest" | "jest" | "mocha" | "playwright" | "nextest" | "cargo-nextest"
        | "rspec" | "phpunit" | "ctest" | "gotestsum" | "ava" | "bats" | "cypress" | "k6"
        | "tox" | "nox" | "xcodebuild" | "xcodegen" | "xcrun" | "fastlane" | "pod" | "gradle"
        | "gradlew" | "mvn" | "mvnw" | "dotnet" | "zig" | "make" | "gmake" | "cmake" | "ninja"
        | "meson" | "bazel" | "bazelisk" | "buck" | "buck2" | "just" | "scons" | "ant" | "sbt"
        | "mill" | "cabal" | "stack" | "dune" | "gleam" | "earthly" | "dagger"
        | "docker-compose" | "rustc" | "rustdoc" | "rustfmt" | "clippy" | "clippy-driver"
        | "gcc" | "g++" | "cc" | "c++" | "clang" | "clang++" | "javac" | "kotlinc" | "swiftc"
        | "tsc" | "eslint" | "prettier" | "biome" | "swiftlint" | "ruff" | "mypy" | "pyright"
        | "flake8" | "pylint" | "black" | "isort" | "esbuild" | "webpack" | "vite" | "rollup"
        | "swc" | "oxlint" | "turbo" | "nx" | "lerna" | "trunk" | "wasm-pack" | "maturin"
        | "flutter" | "dart" | "mix" | "bundle" | "rake" | "uv" | "poetry" | "pip" | "pip3"
        | "conda" | "pdm" | "hatch" | "rye" | "terraform" | "tofu" | "pulumi" | "helm" | "fly"
        | "flyctl" | "vercel" | "netlify" | "wrangler" | "brew" | "apt" | "apt-get" | "pacman"
        | "yay" | "paru" | "dnf" | "apk" | "nix" => StepPriority::Primary,
        _ => StepPriority::General,
    }
}

fn step_within(step: &[String]) -> Option<String> {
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
        "git" => {
            let (sub_idx, sub) = git_subcommand(args)?;
            if sub != "grep" {
                return None;
            }
            let after: Vec<&str> = args
                .get(sub_idx + 1..)
                .unwrap_or_default()
                .iter()
                .map(String::as_str)
                .filter(|arg| !arg.starts_with('-'))
                .collect();
            after.get(1..).and_then(|rest| rest.last()).copied()
        }
        _ => None,
    }?;
    (!matches!(place, "." | "./")).then(|| place.to_owned())
}

/// What a command does, read from its primary step, and what it reads, searches for or lists.
#[cfg(test)]
pub(super) fn command_intent(command: &str) -> (ToolIntent, Option<String>) {
    let Some(selected) = primary_step(command) else {
        return (ToolIntent::Run, None);
    };
    step_intent(&selected.step.words)
}

fn step_intent(step: &[String]) -> (ToolIntent, Option<String>) {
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
        "git" => match git_subcommand(args) {
            Some((sub_idx, "grep")) => {
                let pattern = args
                    .get(sub_idx + 1..)
                    .unwrap_or_default()
                    .iter()
                    .find(|arg| !arg.starts_with('-'))
                    .cloned();
                (ToolIntent::Search, pattern)
            }
            Some((_, "show" | "cat-file")) => (ToolIntent::Read, None),
            Some((_, "commit")) => (ToolIntent::Commit, None),
            _ => (ToolIntent::Git, None),
        },
        "pytest" | "vitest" | "jest" | "mocha" | "playwright" | "nextest" | "cargo-nextest" => {
            (ToolIntent::Test, None)
        }
        "tsc" | "eslint" | "prettier" | "biome" | "clippy" | "swiftlint" | "rustfmt" | "ruff"
        | "mypy" | "make" | "gmake" | "ninja" | "gradle" | "gradlew" | "xcodebuild" => {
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
        "cargo" => match cargo_subcommand(args).unwrap_or_default() {
            "test" | "nextest" => (ToolIntent::Test, None),
            "build" | "check" | "clippy" | "fmt" | "vet" | "lint" | "doc" => {
                (ToolIntent::Build, None)
            }
            _ => (ToolIntent::Run, None),
        },
        "go" | "swift" | "dotnet" | "mvn" | "mvnw" | "zig" => match sub {
            "test" | "nextest" => (ToolIntent::Test, None),
            "build" | "check" | "clippy" | "fmt" | "vet" | "lint" | "doc" => {
                (ToolIntent::Build, None)
            }
            _ => (ToolIntent::Run, None),
        },
        "pnpm" | "npm" | "yarn" | "bun" | "npx" | "bunx" | "deno" => {
            let script = js_script(args).unwrap_or_default();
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
    pub verb: Option<&'static str>,
    pub icon: Option<&'static str>,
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
    "--dir",
    "--cwd",
    "--prefix",
    "--bin",
    "--test",
    "--example",
    "--profile",
    "--config",
    "-k",
];

/// A command in the words of what it does, when it does one of the things a row names:
/// searching, reading, listing, testing, building or git. A single plain command stays as
/// typed; a compound chain names its primary step and how many other steps rode along.
pub(super) fn said(command: &str) -> Option<Said> {
    let selected = primary_step(command)?;
    let with_others =
        |detail: Option<String>| match (detail.filter(|d| !d.is_empty()), selected.others) {
            (Some(detail), 0) => Some(detail),
            (None, 0) => None,
            (Some(detail), n) => Some(format!("{detail} · and {n} more")),
            (None, n) => Some(format!("and {n} more")),
        };
    if let Some(mut said) = said_step(&selected.step.words) {
        said.detail = with_others(said.detail);
        return Some(said);
    }
    if selected.compound && !selected.step.display.is_empty() {
        let target = match selected.step.display.char_indices().nth(240) {
            Some((at, _)) => format!("{}…", selected.step.display.get(..at).unwrap_or_default()),
            None => selected.step.display,
        };
        return Some(Said {
            verb: None,
            icon: None,
            target,
            detail: with_others(None),
        });
    }
    None
}

fn said_step(step: &[String]) -> Option<Said> {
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
            verb: Some(verb),
            icon: Some(icon),
            target,
            detail: detail.filter(|detail| !detail.is_empty()),
        })
    };
    if program == "git" {
        let (sub_idx, sub) = git_subcommand(args).unwrap_or((0, ""));
        let after = args.get(sub_idx + 1..).unwrap_or_default();
        let rest = || {
            after
                .iter()
                .map(String::as_str)
                .filter(|arg| !arg.starts_with('-'))
                .collect::<Vec<_>>()
                .join(" ")
        };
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
                let message = after
                    .iter()
                    .position(|arg| matches!(arg.as_str(), "-m" | "--message"))
                    .and_then(|at| after.get(at + 1))
                    .map(|message| message.lines().next().unwrap_or_default().to_owned());
                said(
                    "commit",
                    "commit",
                    message.or(Some("staged changes".into())),
                    None,
                )
            }
            "grep" => None,
            _ => said(
                "git",
                "git",
                Some(args.get(sub_idx..).unwrap_or(args).join(" ")),
                None,
            ),
        };
    }
    let (intent, subject) = step_intent(step);
    match intent {
        ToolIntent::Search => said("search", "search", subject, step_within(step)),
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
            toolchain if program == "cargo" && rest.is_empty() && toolchain.starts_with('+') => {}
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
            | "mvnw"
            | "zig"
            | "make"
            | "gmake"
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
