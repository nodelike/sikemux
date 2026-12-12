//! The command line an agent runs with in a terminal: its model, effort,
//! permission mode and the session it resumes, in each CLI's own flags.

use crate::agent_catalog::{self, AgentEntry, Resume};
use crate::launch::PermissionMode;

/// How the person runs a terminal agent.
#[derive(Clone, Debug)]
pub struct TerminalRun<'a> {
    pub resume_id: Option<&'a str>,
    pub permission_mode: PermissionMode,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
}

/// The closest effort the CLI takes to the one the person chose.
fn effort(agent: &AgentEntry, chosen: &str) -> Option<&'static str> {
    let near = if chosen == "ultra" { "max" } else { chosen };
    let supported = agent.efforts.iter().copied();
    supported
        .clone()
        .find(|effort| *effort == chosen)
        .or_else(|| supported.into_iter().find(|effort| *effort == near))
}

/// The CLI's flags for Sikemux's Normal, Auto and YOLO modes. A mode the agent
/// lacks runs as Normal.
pub fn permission_args(agent: &AgentEntry, mode: PermissionMode) -> Vec<String> {
    let flags = &agent.terminal;
    let args = match mode {
        PermissionMode::Bypass => flags.bypass,
        PermissionMode::Auto => flags.auto,
        PermissionMode::WorkspaceWrite => None,
    }
    .unwrap_or(flags.normal);
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

pub fn args(provider: &str, run: &TerminalRun<'_>) -> Vec<String> {
    let Some(agent) = agent_catalog::agent(provider) else {
        return Vec::new();
    };
    let flags = &agent.terminal;
    let model = run.model.map(str::trim).filter(|model| !model.is_empty());
    let effort = run.effort.and_then(|chosen| effort(agent, chosen));
    let mut args = Vec::new();
    if let Resume::Subcommand(subcommand) = flags.resume {
        args.extend(run.resume_id.map(|_| subcommand.to_owned()));
    }
    if let Some(model) = model {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    if let (Some(effort), Some([flag, value])) = (effort, flags.effort) {
        args.extend([flag.to_owned(), value.replace("{}", effort)]);
    }
    args.extend(permission_args(agent, run.permission_mode));
    if model.is_some() || effort.is_some() {
        args.extend(flags.with_choices.iter().map(|arg| (*arg).to_owned()));
    }
    if let Some(resume_id) = run.resume_id {
        if let Resume::Flag(flag) = flags.resume {
            args.push(flag.to_owned());
        }
        args.push(resume_id.to_owned());
    }
    args
}

/// The session a terminal agent's command resumes, read from its arguments.
pub fn resumed_session<'a>(provider: &str, args: &'a [String]) -> Option<&'a str> {
    match agent_catalog::agent(provider)?.terminal.resume {
        Resume::Subcommand(subcommand) => (args.first()? == subcommand)
            .then(|| args.last().map(String::as_str))
            .flatten(),
        Resume::Flag(flag) => args.windows(2).find_map(|pair| match pair {
            [name, value] if name == flag => Some(value.as_str()),
            _ => None,
        }),
    }
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
