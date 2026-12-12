use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use sikemux_wire::pty::task::{TaskSource, TaskSpawnRequest};

use crate::error::{PtyError, PtyResult};
use crate::validate_pty_dimensions;

const MAX_TASK_EXECUTION_ID_BYTES: usize = 8 * 1024;
const MAX_TASK_TERMINAL_KEY_BYTES: usize = 8 * 1024;
const MAX_TASK_ID_BYTES: usize = 128;
const MAX_TASK_LABEL_BYTES: usize = 256;
const MAX_TASK_PROJECT_BYTES: usize = 4 * 1024;
const MAX_TASK_COMMAND_BYTES: usize = 16 * 1024;
const MAX_TASK_CWD_BYTES: usize = 4 * 1024;
const MAX_TASK_ENV_ENTRIES: usize = 128;
const MAX_TASK_ENV_KEY_BYTES: usize = 256;
const MAX_TASK_ENV_VALUE_BYTES: usize = 8 * 1024;
const MAX_TASK_ENV_TOTAL_BYTES: usize = 64 * 1024;
const MAX_TASK_SIGNAL_BYTES: usize = 128;
const TASK_EXIT_RETENTION: Duration = Duration::from_secs(10 * 60);
pub const MAX_RETAINED_EXITED_TASK_PTYS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskProcessExit {
    pub code: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
}

impl TaskProcessExit {
    pub fn from_status(status: Option<&portable_pty::ExitStatus>) -> Self {
        let signal = status
            .and_then(portable_pty::ExitStatus::signal)
            .and_then(|signal| {
                let mut remaining = MAX_TASK_SIGNAL_BYTES;
                let bounded = signal
                    .chars()
                    .filter(|character| !character.is_control())
                    .take_while(|character| {
                        let bytes = character.len_utf8();
                        if bytes > remaining {
                            return false;
                        }
                        remaining -= bytes;
                        true
                    })
                    .collect::<String>();
                (!bounded.is_empty()).then_some(bounded)
            });
        Self {
            code: status.map_or(1, portable_pty::ExitStatus::exit_code),
            signal,
        }
    }
}

pub struct ValidatedTaskPaths {
    pub project: PathBuf,
    pub cwd: PathBuf,
}

fn valid_task_text(value: &str, max_bytes: usize, require_trimmed: bool) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && !value.trim().is_empty()
        && (!require_trimmed || value.trim() == value)
        && !value.chars().any(char::is_control)
}

fn valid_task_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_TASK_ID_BYTES
        && value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric() || (index > 0 && matches!(byte, b'.' | b'_' | b':' | b'-'))
        })
        && !matches!(value, "__proto__" | "constructor" | "prototype")
}

fn validate_task_environment(
    environment: &HashMap<String, String>,
    windows: bool,
) -> PtyResult<()> {
    if environment.len() > MAX_TASK_ENV_ENTRIES {
        return Err(PtyError::BadArg("task environment has too many entries"));
    }
    let mut total_bytes = 0usize;
    let mut normalized_keys = HashSet::with_capacity(environment.len());
    for (key, value) in environment {
        if key.is_empty()
            || key.len() > MAX_TASK_ENV_KEY_BYTES
            || key.contains('=')
            || key.chars().any(char::is_control)
            || matches!(key.as_str(), "__proto__" | "constructor" | "prototype")
        {
            return Err(PtyError::BadArg("task environment contains an invalid key"));
        }
        if value.len() > MAX_TASK_ENV_VALUE_BYTES || value.contains('\0') {
            return Err(PtyError::BadArg(
                "task environment contains an invalid value",
            ));
        }
        let normalized = if windows {
            key.to_lowercase()
        } else {
            key.clone()
        };
        if !normalized_keys.insert(normalized) {
            return Err(PtyError::BadArg("task environment contains duplicate keys"));
        }
        total_bytes = total_bytes
            .checked_add(key.len())
            .and_then(|total| total.checked_add(value.len()))
            .ok_or(PtyError::BadArg("task environment is too large"))?;
        if total_bytes > MAX_TASK_ENV_TOTAL_BYTES {
            return Err(PtyError::BadArg("task environment is too large"));
        }
    }
    Ok(())
}

pub fn validate_task_request(request: &TaskSpawnRequest) -> PtyResult<ValidatedTaskPaths> {
    if !valid_task_text(&request.execution_id, MAX_TASK_EXECUTION_ID_BYTES, true) {
        return Err(PtyError::BadArg("invalid task execution id"));
    }
    if !valid_task_text(&request.terminal_key, MAX_TASK_TERMINAL_KEY_BYTES, true) {
        return Err(PtyError::BadArg("invalid task terminal key"));
    }
    if !valid_task_id(&request.task_id) {
        return Err(PtyError::BadArg("invalid task id"));
    }
    if !valid_task_text(&request.label, MAX_TASK_LABEL_BYTES, true) {
        return Err(PtyError::BadArg("invalid task label"));
    }
    if !valid_task_text(&request.project, MAX_TASK_PROJECT_BYTES, false)
        || !Path::new(&request.project).is_absolute()
    {
        return Err(PtyError::BadArg("invalid task project"));
    }
    if request.command.is_empty()
        || request.command.len() > MAX_TASK_COMMAND_BYTES
        || request.command.trim().is_empty()
        || request.command.contains('\0')
    {
        return Err(PtyError::BadArg("invalid task command"));
    }
    if !valid_task_text(&request.cwd, MAX_TASK_CWD_BYTES, false)
        || !Path::new(&request.cwd).is_absolute()
    {
        return Err(PtyError::BadArg("invalid task working directory"));
    }
    if request
        .agent_id
        .as_ref()
        .is_some_and(|agent_id| !valid_task_text(agent_id, MAX_TASK_ID_BYTES, false))
    {
        return Err(PtyError::BadArg("invalid task agent id"));
    }
    validate_pty_dimensions(request.cols, request.rows)?;
    validate_task_environment(&request.env, cfg!(windows))?;
    let project = sikemux_process::files::real_path(&request.project)
        .map_err(|_| PtyError::BadArg("invalid task project"))?;
    if !project.is_dir() {
        return Err(PtyError::BadArg("invalid task project"));
    }
    let cwd = sikemux_process::files::real_path(&request.cwd)
        .map_err(|_| PtyError::BadArg("invalid task working directory"))?;
    if !cwd.is_dir() || !cwd.starts_with(&project) {
        return Err(PtyError::BadArg(
            "task working directory must be inside its project",
        ));
    }
    Ok(ValidatedTaskPaths { project, cwd })
}

fn task_retention_elapsed(exited_at_ms: u64, now_ms: u64, has_subscribers: bool) -> bool {
    exited_at_ms != 0
        && !has_subscribers
        && now_ms.saturating_sub(exited_at_ms) >= TASK_EXIT_RETENTION.as_millis() as u64
}

pub fn should_signal_process_on_drain(is_task: bool, task_exited_at_ms: u64) -> bool {
    !is_task || task_exited_at_ms == 0
}

pub fn task_process_needs_force_backstop(is_task: bool, task_exited_at_ms: u64) -> bool {
    is_task && task_exited_at_ms == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskRetentionCandidate {
    pub id: u32,
    pub exited_at_ms: u64,
    pub has_subscribers: bool,
}

pub fn task_reclamation_plan(
    mut candidates: Vec<TaskRetentionCandidate>,
    now: u64,
    max_retained: usize,
) -> Vec<u32> {
    candidates.retain(|candidate| candidate.exited_at_ms != 0 && !candidate.has_subscribers);
    candidates.sort_unstable_by_key(|candidate| (candidate.exited_at_ms, candidate.id));
    let excess = candidates.len().saturating_sub(max_retained);
    candidates
        .into_iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            (index < excess || task_retention_elapsed(candidate.exited_at_ms, now, false))
                .then_some(candidate.id)
        })
        .collect()
}

#[cfg(test)]
#[path = "task_tests.rs"]
mod tests;
