//! Tasks an agent starts, reads and stops, and telling it when one fails.

use super::*;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
pub use sikemux_calls::harness::RunSelector;

pub(crate) async fn stop_run(core: &Arc<Core>, execution_id: &str) -> Result<Run, String> {
    let kill = core
        .harness()
        .change(|state| -> Result<Option<SessionId>, String> {
            let run = state
                .runs
                .by_execution(execution_id)
                .ok_or_else(|| String::from(crate::harness::runs::NOT_IN_PROJECT))?;
            let exited = run.exit_code.is_some();
            match (run.pty_id, run.status) {
                (None, RunStatus::AwaitingTrust | RunStatus::Starting) => {
                    state.set_status(execution_id, RunStatus::Stopped);
                    Ok(None)
                }
                (None, _) | (Some(_), RunStatus::Completed | RunStatus::Stopped) => Ok(None),
                (Some(_), RunStatus::Failed) if exited => Ok(None),
                (Some(pty_id), _) => {
                    state.set_status(execution_id, RunStatus::Stopping);
                    Ok(Some(pty_id))
                }
            }
        })?;
    if let Some(pty_id) = kill {
        if let Some(target) = core.session(pty_id) {
            let killing = core.clone();
            let _ = blocking(move || {
                session::kill(&killing, &target);
                Ok(())
            })
            .await;
        }
        core.harness().change(|state| {
            if state
                .runs
                .by_execution(execution_id)
                .is_some_and(|run| run.status == RunStatus::Stopping)
            {
                state.set_status(execution_id, RunStatus::Stopped);
            }
        });
    }
    let run = core.harness().read(|state| {
        state
            .runs
            .by_execution(execution_id)
            .cloned()
            .ok_or_else(|| String::from(crate::harness::runs::NOT_IN_PROJECT))
    })?;
    let label = run.label.as_deref().unwrap_or(&run.task_id);
    core.tailscale()
        .on_process_ended(core, execution_id, Some(label))
        .await;
    Ok(run)
}

/// Stops the active runs that match, such as the ones a closed project or
/// agent leaves behind.
pub(crate) async fn stop_runs(core: &Arc<Core>, selector: RunSelector) {
    let matching = core.harness().read(|state| {
        state.runs.matching(|run| {
            run.status.is_active()
                && selector
                    .execution_id
                    .as_ref()
                    .is_none_or(|id| *id == run.execution_id)
                && selector
                    .project
                    .as_ref()
                    .is_none_or(|project| *project == run.project)
                && selector
                    .agent_id
                    .as_ref()
                    .is_none_or(|agent| run.agent_id.as_ref() == Some(agent))
        })
    });
    for execution_id in matching {
        let _ = stop_run(core, &execution_id).await;
    }
}

/// An absolute `cwd` inside the project, as the relative one tasks take.
pub(super) fn within_project(project: &str, cwd: &str) -> String {
    let real = |path: &str| {
        sikemux_process::files::real_path(path).unwrap_or_else(|_| PathBuf::from(path))
    };
    match real(cwd).strip_prefix(real(project)) {
        Ok(inside) if Path::new(cwd).is_absolute() => match inside.to_string_lossy() {
            inside if inside.is_empty() => ".".to_owned(),
            inside => inside.into_owned(),
        },
        _ => cwd.to_owned(),
    }
}

/// An absolute `cwd` outside the caller's checkout `project` that is still in the same project,
/// such as another repository's checkout beside it, as the real path to start in.
fn sibling_checkout(core: &Core, project: &str, params: &Value) -> Option<String> {
    let cwd = params["cwd"]
        .as_str()
        .filter(|cwd| Path::new(cwd).is_absolute())?;
    let real = sikemux_process::files::real_path(cwd).ok()?;
    let checkout = sikemux_process::files::real_path(project).ok()?;
    let workspaces = core.workspaces();
    let same_project = workspaces.project_of(&real) == workspaces.project_of(&checkout);
    (real.is_dir() && !real.starts_with(&checkout) && same_project)
        .then(|| real.to_string_lossy().into_owned())
}

fn split_shell_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while let Some(&b) = bytes.get(i) {
        match quote {
            Some(q) => {
                if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
            }
            None => match b {
                b'\'' | b'"' => {
                    quote = Some(b);
                    i += 1;
                }
                b'\\' if i + 1 < bytes.len() => i += 2,
                b';' | b'\n' => {
                    if let Some(seg) = command.get(start..i) {
                        segments.push(seg);
                    }
                    i += 1;
                    start = i;
                }
                b'&' if bytes.get(i + 1) == Some(&b'&') => {
                    if let Some(seg) = command.get(start..i) {
                        segments.push(seg);
                    }
                    i += 2;
                    start = i;
                }
                b'|' => {
                    if let Some(seg) = command.get(start..i) {
                        segments.push(seg);
                    }
                    i += if bytes.get(i + 1) == Some(&b'|') {
                        2
                    } else {
                        1
                    };
                    start = i;
                }
                _ => i += 1,
            },
        }
    }
    if let Some(seg) = command.get(start..) {
        segments.push(seg);
    }
    segments
}

fn segment_restarts_sikemux(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let targets_sikemux = [
        "sikemux",
        "sikemux-host",
        "sikemux-gpui",
        "sikemux-core",
        "com.nodelike.sikemux",
    ]
    .iter()
    .any(|target| lower.contains(target));
    if !targets_sikemux {
        return false;
    }
    let has_word = |word: &str| {
        lower.match_indices(word).any(|(idx, _)| {
            let before = lower
                .get(..idx)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            let after = lower
                .get(idx + word.len()..)
                .and_then(|s| s.chars().next())
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            before && after
        })
    };
    has_word("killall")
        || has_word("pkill")
        || (has_word("kill") && (lower.contains("pgrep") || lower.contains("pidof")))
        || (has_word("osascript") && (lower.contains("quit") || lower.contains("kill")))
        || (has_word("launchctl")
            && ["kickstart", "stop", "bootout", "kill", "unload"]
                .iter()
                .any(|sub| has_word(sub)))
        || (has_word("systemctl") && ["restart", "stop", "kill"].iter().any(|sub| has_word(sub)))
}

fn restarts_sikemux(command: &str) -> bool {
    split_shell_segments(command)
        .into_iter()
        .any(segment_restarts_sikemux)
}

pub(super) fn launch_target(
    state: &mut State,
    project: &str,
    params: &Value,
    restart: bool,
    sibling: Option<&str>,
) -> Result<(String, Option<CommandLaunch>), String> {
    if restart {
        let task_id = required_text(params, "processId")?;
        let spec = if task_id.starts_with(COMMAND_TASK_PREFIX) {
            Some(state.earlier_command(project, task_id)?)
        } else {
            None
        };
        return Ok((task_id.to_owned(), spec));
    }
    let task_id = text(params, "processId")?;
    let has_command = params.get("command").is_some();
    match task_id {
        Some(_) if has_command => Err("Pass either processId or command, not both".into()),
        None if !has_command => Err("processId or command is required".into()),
        None => {
            let command = required_text(params, "command")?;
            if restarts_sikemux(command) {
                return Err(
                    "Blocked: agents may not kill, quit, or restart Sikemux (stops running agents and interrupts the user's work).".into(),
                );
            }
            let label = text(params, "label")?;
            if label.is_some_and(|label| label.chars().count() > 80) {
                return Err("label must be at most 80 characters".into());
            }
            let cwd = match sibling {
                Some(sibling) => sibling.to_owned(),
                None => {
                    let cwd = text(params, "cwd")?.map(|cwd| within_project(project, cwd));
                    command_cwd(cwd.as_deref())?
                }
            };
            let task_id = command_task_id(command, &cwd, label);
            Ok((
                task_id,
                Some(CommandLaunch {
                    command: command.to_owned(),
                    cwd,
                    label: label.map_or_else(|| command_label(command), str::to_owned),
                    needs: needs_of(params)?,
                }),
            ))
        }
        Some(task_id) => {
            if params.get("cwd").is_some()
                || params.get("label").is_some()
                || params.get("needs").is_some()
            {
                return Err(
                    "cwd, label and needs go with command; a sikemux.json process sets its own"
                        .into(),
                );
            }
            Ok((task_id.to_owned(), None))
        }
    }
}

pub(super) enum Begun {
    Existing(String),
    New {
        execution_id: String,
        /// The run a restart replaces.
        previous: Option<String>,
    },
}

pub(super) fn begin_start(
    core: &Core,
    project: &str,
    agent_id: Option<&str>,
    params: &Value,
    key: &str,
    restart: bool,
) -> Result<Begun, String> {
    if let Some(why) = crate::server::yolo_policy::kept_elsewhere(core, Path::new(project)) {
        return Err(why);
    }
    let sibling = sibling_checkout(core, project, params);
    core.harness().change(|state| {
        let (task_id, mut spec) =
            launch_target(state, project, params, restart, sibling.as_deref())?;
        if !restart {
            if let Some(existing) = state.runs.keyed(project, key, &task_id)? {
                return Ok(Begun::Existing(existing));
            }
            if task_id.starts_with(COMMAND_TASK_PREFIX) && spec.is_none() {
                spec = Some(state.earlier_command(project, &task_id)?);
            }
            if let Some(active) = state.runs.active(project, &task_id) {
                let execution_id = active.execution_id.clone();
                state
                    .runs
                    .remember_key(project, key, &task_id, &execution_id)?;
                return Ok(Begun::Existing(execution_id));
            }
        }
        let previous = if restart {
            state.runs.latest(project, &task_id)
        } else {
            spec.as_ref().zip(agent_id).and_then(|(spec, agent_id)| {
                state
                    .runs
                    .same_label(project, agent_id, &spec.label, &task_id)
            })
        }
        .map(|run| run.execution_id.clone());
        let execution_id = uuid::Uuid::new_v4().to_string();
        let mut run = Run::new(execution_id.clone(), task_id.clone(), project.to_owned());
        run.agent_id = agent_id.map(str::to_owned);
        run.ready_when = text(params, "readyWhen")?.map(str::to_owned);
        if let Some(spec) = &spec {
            run.label = Some(spec.label.clone());
            run.command = Some(spec.command.clone());
        }
        run.launch_spec = spec;
        state.runs.insert(run)?;
        if let Err(error) = state
            .runs
            .remember_key(project, key, &task_id, &execution_id)
        {
            state.runs.remove(&execution_id);
            return Err(error);
        }
        state.journals.append(
            project,
            RunStatus::Starting.event_kind(),
            Some(&execution_id),
            Some(&task_id),
        );
        Ok(Begun::New {
            execution_id,
            previous,
        })
    })
}

pub(super) fn launch_finished(
    core: &Core,
    execution_id: &str,
    result: Result<Option<String>, String>,
) {
    core.harness().change(|state| {
        let Some(run) = state.runs.by_execution_mut(execution_id) else {
            return;
        };
        let message = match result {
            Ok(preview_url) => {
                run.launch = Launch::Done;
                run.preview_url = preview_url;
                return;
            }
            Err(message) => message,
        };
        run.launch = Launch::Failed(message.clone());
        run.error.get_or_insert(message);
        if run.pty_id.is_none() && run.status.is_active() {
            state.set_status(execution_id, RunStatus::Failed);
        }
    });
}

/// Launches a run in the background. `checked` says the person already saw
/// what could stop it.
pub(super) fn launch(
    core: &Arc<Core>,
    execution_id: String,
    previous: Option<String>,
    checked: bool,
) {
    let core = core.clone();
    tokio::spawn(async move {
        let result = super::super::tasks::launch(&core, &execution_id, previous, checked).await;
        let succeeded_preview = result.as_ref().ok().cloned();
        launch_finished(&core, &execution_id, result);
        match succeeded_preview {
            Some(preview_url) => {
                core.tailscale()
                    .finish_restart(&core, &execution_id, preview_url.as_deref())
                    .await;
            }
            None => {
                core.tailscale().cancel_restart(&core, &execution_id).await;
            }
        }
    });
}

/// Starts the project's process `task_id` in the checkout at `dir` as the person's, so the page
/// that checkout serves can be tried, or finds the run of it already going there. Answers the
/// run's id.
pub(crate) fn start_served(core: &Arc<Core>, dir: &str, task_id: &str) -> Result<String, String> {
    let params = json!({ "processId": task_id });
    let key = format!("served:{dir}:{task_id}");
    match begin_start(core, dir, None, &params, &key, false)? {
        Begun::Existing(execution_id) => Ok(execution_id),
        Begun::New {
            execution_id,
            previous,
        } => {
            launch(core, execution_id.clone(), previous, false);
            Ok(execution_id)
        }
    }
}

/// The person starts a task, in place of its own last run. Answers the new
/// run's id.
pub(crate) fn start_for_person(
    core: &Arc<Core>,
    project: &str,
    task_id: &str,
) -> Result<String, String> {
    let params = json!({ "processId": task_id });
    let key = uuid::Uuid::new_v4().to_string();
    let Begun::New {
        execution_id,
        previous,
    } = begin_start(core, project, None, &params, &key, true)?
    else {
        return Err("The process did not start".into());
    };
    launch(core, execution_id.clone(), previous, true);
    Ok(execution_id)
}

/// How long a heavy command a run starts takes to ask the host for its turn.
const LINE_ASKS_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);
const LINE_LOOK_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

pub(super) async fn process_start(
    core: &Arc<Core>,
    request: &HarnessRequest,
    restart: bool,
) -> Result<Value, String> {
    let until = Instant::now() + START_BUDGET;
    let (key, ready_when) = if restart {
        (uuid::Uuid::new_v4().to_string(), None)
    } else {
        let key = text(&request.params, "idempotencyKey")?
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
        if key.chars().count() > 128 {
            return Err("idempotencyKey must be at most 128 characters".into());
        }
        (key, text(&request.params, "readyWhen")?.map(str::to_owned))
    };
    let begun = begin_start(
        core,
        &request.project,
        request.agent_id.as_deref(),
        &request.params,
        &key,
        restart,
    )?;
    let (execution_id, started) = match begun {
        Begun::Existing(execution_id) => (execution_id, false),
        Begun::New {
            execution_id,
            previous,
        } => {
            launch(core, execution_id.clone(), previous, false);
            (execution_id, true)
        }
    };
    let mut answer = answer_start(core, &request.project, &execution_id, until, ready_when).await?;
    if let Some(said) = in_line(core, &execution_id).await {
        set_param(&mut answer, "inLine", said.into());
    }
    if let Some(wake) = text(&request.params, "wake")?.filter(|_| started) {
        let woken = wake_on_exit(core, request, &execution_id, wake).await?;
        set_param(&mut answer, "wake", woken);
    }
    Ok(answer)
}

/// The trigger `wake` asks for, set on the run just started so no second call needs its id.
async fn wake_on_exit(
    core: &Arc<Core>,
    request: &HarnessRequest,
    execution_id: &str,
    prompt: &str,
) -> Result<Value, String> {
    let shown = ["label", "command", "processId"]
        .iter()
        .find_map(|field| text(&request.params, field).ok().flatten())
        .unwrap_or(execution_id);
    let title: String = shown.chars().take(120).collect();
    let trigger = HarnessRequest {
        method: "trigger.add".to_owned(),
        params: json!({ "title": title, "prompt": prompt, "process": execution_id }),
        ..request.clone()
    };
    super::super::triggers::add(core, &trigger).await
}

/// The names of the project's things `process_start` was asked to hold while the command runs.
fn needs_of(params: &Value) -> Result<Vec<String>, String> {
    match params.get("needs") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                name.as_str().map(str::to_owned).ok_or_else(|| {
                    "needs must list the names of the project's resources".to_owned()
                })
            })
            .collect(),
        Some(_) => Err("needs must list the names of the project's resources".into()),
    }
}

/// What the run's heavy command says of its place in the host's line, or what it waits for of
/// what it needs, when it waits.
async fn in_line(core: &Core, execution_id: &str) -> Option<String> {
    if let Some(wants) = core.line().wanted_by_run(core, execution_id) {
        return Some(format!(
            "It waits to start: {wants}. It starts by itself once it may have everything it needs; park on its exit with trigger_add rather than polling."
        ));
    }
    let run = core.harness().run_of(execution_id)?;
    let (command, cwd) = (run.command?, run.cwd.unwrap_or(run.project));
    if !crate::git_guard::waits_in_line(&command, Path::new(&cwd)) {
        return None;
    }
    let until = Instant::now() + LINE_ASKS_WITHIN;
    while Instant::now() < until {
        if let Some(line) = core.line().waiting_for_run(execution_id) {
            let wait = match line.expected_ms {
                Some(ms) => format!(", about {} min", (ms / 60_000).max(1)),
                None => String::new(),
            };
            return Some(format!(
                "`{}` waits in line for its turn on the host: place {}{wait}. It starts by itself; park on its exit with trigger_add rather than polling.",
                line.what, line.place
            ));
        }
        tokio::time::sleep(LINE_LOOK_EVERY).await;
    }
    None
}

pub(super) async fn answer_start(
    core: &Core,
    project: &str,
    execution_id: &str,
    until: Instant,
    ready_when: Option<String>,
) -> Result<Value, String> {
    let harness = core.harness();
    loop {
        let mut changed = harness.changes.subscribe();
        let run = harness.read(|state| state.run(project, execution_id))?;
        match &run.launch {
            Launch::Failed(message) => return Err(message.clone()),
            Launch::Done => break,
            Launch::Pending => {}
        }
        let waits_for_a_thing = core.line().wanted_by_run(core, execution_id).is_some();
        if run.status == RunStatus::AwaitingTrust
            || !run.status.is_active()
            || waits_for_a_thing
            || Instant::now() >= until
        {
            break;
        }
        tokio::select! {
            _ = changed.changed() => {}
            _ = tokio::time::sleep_until(until.min(Instant::now() + LINE_LOOK_EVERY)) => {}
        }
    }
    let run = harness.read(|state| state.run(project, execution_id))?;
    let note = match run.status {
        RunStatus::AwaitingTrust => Some(AWAITING_TRUST_NOTE),
        RunStatus::Starting => Some(STARTING_NOTE),
        _ => None,
    };
    if let Some(note) = note {
        return Ok(match ready_when {
            Some(_) => with_fields(core, &run, json!({ "ready": false, "note": note })),
            None => with_fields(core, &run, json!({ "note": note })),
        });
    }
    let Some(pattern) = ready_when else {
        return Ok(with_fields(core, &run, json!({})));
    };
    let ready = output_appears(core, project, execution_id, &pattern, until).await?;
    let latest = harness.read(|state| state.run(project, execution_id))?;
    Ok(if ready || latest.status != RunStatus::Running {
        with_fields(core, &latest, json!({ "ready": ready }))
    } else {
        with_fields(
            core,
            &latest,
            json!({ "ready": false, "note": NOT_READY_NOTE }),
        )
    })
}

pub(super) async fn output_appears(
    core: &Core,
    project: &str,
    execution_id: &str,
    pattern: &str,
    until: Instant,
) -> Result<bool, String> {
    loop {
        let mut changed = core.harness().changes.subscribe();
        let mut output = core.harness().output_wake.subscribe();
        let run = core
            .harness()
            .read(|state| state.run(project, execution_id))?;
        if run_printed(core, &run, pattern).await {
            return Ok(true);
        }
        if !matches!(run.status, RunStatus::Starting | RunStatus::Running)
            || Instant::now() >= until
        {
            return Ok(false);
        }
        let poll = (Instant::now() + READY_POLL).min(until);
        tokio::select! {
            _ = changed.changed() => {}
            _ = output.changed() => {}
            _ = tokio::time::sleep_until(poll) => {}
        }
    }
}

/// A run an agent started that ended with an error nobody asked for.
pub(crate) struct FailedRun {
    pub(crate) agent_id: String,
    pub(crate) project: String,
    pub(crate) pty_id: SessionId,
    pub(crate) execution_id: String,
    pub(crate) label: String,
    pub(crate) reason: String,
}

/// Tells the agent its run died, so a crashed dev server does not go unnoticed
/// while the agent works on something else.
pub(crate) fn tell_agent_run_failed(core: &Core, run: FailedRun) {
    let (Some(core), Some(runtime)) = (core.arc(), core.runtime()) else {
        return;
    };
    runtime.spawn(async move {
        let mut text = format!(
            "Your process \"{}\" (executionId {}) stopped: {}. Read its output with process_read, fix the cause, and start it again with process_start under the same label.",
            run.label, run.execution_id, run.reason
        );
        if let Some(held) = port_holders(&core, &run).await {
            text.push(' ');
            text.push_str(&held);
        }
        let _ = super::super::messages::from_sikemux(&core, run.agent_id, text).await;
    });
}

/// When a run died because its port was taken, says what in the project listens on which
/// port, so the agent uses that server or stops it rather than guessing another port.
pub(super) async fn port_holders(core: &Arc<Core>, run: &FailedRun) -> Option<String> {
    let query = OutputQuery {
        cursor: 0,
        limit: 8192,
        tail: Some(40),
        search: None,
        context: 0,
        plain: true,
    };
    let tail = read_output(core, run.pty_id, query).await.ok()?;
    let tail = String::from_utf8_lossy(&tail.bytes).to_lowercase();
    if !tail.contains("address already in use") && !tail.contains("eaddrinuse") {
        return None;
    }
    let listening = {
        let core = core.clone();
        blocking(move || Ok(super::super::ports::listening_now(&core)))
            .await
            .ok()?
    };
    let held: Vec<String> =
        super::super::ports::for_project(core, listening, Path::new(&run.project))
            .into_iter()
            .filter_map(|port| {
                let holder = match &port.listening.owner {
                    super::super::ports::PortOwner::Task { label, .. } => {
                        format!("process \"{label}\"")
                    }
                    super::super::ports::PortOwner::Agent { label, .. } => format!("agent {label}"),
                    super::super::ports::PortOwner::Terminal { .. } => return None,
                };
                Some(format!("{} is held by {holder}", port.listening.port))
            })
            .collect();
    Some(match held.as_slice() {
        [] => "Its port is taken by a program outside this project's processes and agents; workspace_inspect lists the ports in use.".to_owned(),
        _ => format!(
            "Its port was taken. In this project, {}. Use that server, or stop it with process_stop, rather than picking another port.",
            held.join(", ")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;

    #[tokio::test]
    async fn output_appears_matches_soon_after_start_and_wakes_immediately_on_exit() {
        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        #[cfg(unix)]
        let command = "sleep 0.1; echo streamok; sleep 10";
        #[cfg(windows)]
        let command = "Start-Sleep -Milliseconds 100; echo streamok; Start-Sleep -Seconds 25";

        let request = HarnessRequest {
            id: "start".to_owned(),
            project: project.clone(),
            agent_id: None,
            method: "process.start".to_owned(),
            params: json!({
                "command": command,
                "readyWhen": "streamok",
            }),
        };
        let started = Instant::now();
        let answer = process_start(&core, &request, false).await.unwrap();
        let elapsed = started.elapsed();
        let execution_id = answer["executionId"].as_str().unwrap().to_owned();
        let _ = stop_run(&core, &execution_id).await;

        #[cfg(unix)]
        let max_wait = Duration::from_secs(5);
        #[cfg(windows)]
        let max_wait = Duration::from_secs(15);

        assert_eq!(answer["ready"], json!(true), "answer: {answer}");
        assert!(
            elapsed < max_wait,
            "readyWhen waited too long ({elapsed:?})"
        );

        let exit_id = "exit-wake".to_owned();
        core.harness().change(|state| {
            state
                .runs
                .insert(Run::new(exit_id.clone(), "sh:exit".into(), project.clone()))
                .unwrap();
        });
        let task = TaskSessionInfo {
            execution_id: exit_id.clone(),
            terminal_key: "key".into(),
            task_id: "sh:exit".into(),
            label: "Exit".into(),
            project: project.clone(),
            source: sikemux_pty::task::TaskSource::Project,
            command: "exit 0".into(),
            cwd: project.clone(),
            agent_id: None,
        };
        assert!(!core.harness().session_started(999_001, &task));

        let finishing = core.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            finishing.harness().session_exited(999_001, Some(0), None);
        });
        let started = Instant::now();
        let found = output_appears(
            &core,
            &project,
            &exit_id,
            "never-printed",
            Instant::now() + Duration::from_secs(30),
        )
        .await
        .unwrap();
        assert!(!found);
        assert!(
            started.elapsed() < READY_POLL,
            "output_appears should wake immediately on exit without extra poll delay (took {:?})",
            started.elapsed()
        );
    }

    #[test]
    fn restarts_sikemux_splits_on_shell_operators() {
        assert!(!restarts_sikemux(
            "pkill vite; pnpm --dir ~/proj/sikemux/docs-site dev"
        ));
        assert!(!restarts_sikemux(
            "pkill -f next && cd ~/proj/sikemux && pnpm dev"
        ));
        assert!(!restarts_sikemux("killall node || ls ~/proj/sikemux/app"));
        assert!(restarts_sikemux("pkill sikemux-core; echo done"));
        assert!(restarts_sikemux("echo hi && killall Sikemux"));
        assert!(restarts_sikemux("kill $(pgrep sikemux-host)"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandboxed_process_start_allows_loopback_listen_agent_bin_and_shots_locks_while_blocking_egress(
    ) {
        use std::os::unix::fs::PermissionsExt;

        let data_dir = tempfile::tempdir().unwrap();
        let data_root = sikemux_process::files::real_path(data_dir.path()).unwrap();
        let agent_bin = data_root.join("agent-bin");
        let agent_hook = data_root.join("agent-hook");
        std::fs::create_dir_all(&agent_bin).unwrap();
        std::fs::create_dir_all(&agent_hook).unwrap();
        std::fs::write(data_root.join("vault.json"), "{\"secret\":\"no\"}\n").unwrap();
        let fake_git = agent_bin.join("git");
        std::fs::write(&fake_git, "#!/bin/sh\necho shim-ok\n").unwrap();
        std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(agent_hook.join("hook.json"), "{\"ok\":true}\n").unwrap();

        let core = Arc::new(Core::new(Default::default(), Some(&data_root)).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Mark agent tainted so `prepare_containment` activates macOS Seatbelt WorkspaceWrite +
        // LoopbackProxyOnly, matching the dogfood path reported in Tasks #4165 and #4167.
        let agent_id = "agent-sandbox-loopback-regression";
        core.space().taint().mark_private(agent_id, "vault:test");

        let real_cache_dir = sikemux_process::paths::cache_dir().unwrap();
        let real_shots_dir = real_cache_dir.join("shots");
        let shots_sandbox_parent = real_cache_dir.join("shots-sandbox");
        std::fs::create_dir_all(&shots_sandbox_parent).unwrap();
        std::fs::set_permissions(
            &shots_sandbox_parent,
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();

        struct RemoveDirOnDrop(std::path::PathBuf);
        impl Drop for RemoveDirOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let expected_hash =
            crate::server::launching::sandbox_shots_workspace_hash(std::path::Path::new(&project));
        let expected_leaf = shots_sandbox_parent.join(&expected_hash);
        let sibling_leaf =
            shots_sandbox_parent.join(format!("sibling-probe-{}", std::process::id()));
        std::fs::create_dir_all(&sibling_leaf).unwrap();
        std::fs::set_permissions(&sibling_leaf, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _cleanup_own_leaf = RemoveDirOnDrop(expected_leaf.clone());
        let _cleanup_sibling_leaf = RemoveDirOnDrop(sibling_leaf.clone());

        let py = format!(
            "\
import errno, os, shutil, socket, subprocess
s4 = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s4.bind(('127.0.0.1', 0))
s4.listen(1)
s4.close()
s6 = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
try:
    s6.bind(('::1', 0))
    s6.listen(1)
except OSError as e:
    assert e.errno == errno.EADDRNOTAVAIL, f'unexpected IPv6 loopback bind error: {{e}}'
finally:
    s6.close()
se = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
se.settimeout(2)
egress_blocked = False
try:
    se.connect(('1.1.1.1', 80))
except OSError as e:
    egress_blocked = (e.errno == errno.EPERM)
finally:
    se.close()
assert egress_blocked, 'external egress must fail with EPERM'
out = subprocess.check_output(['git'], env=dict(os.environ, PATH={agent_bin:?} + ':/usr/bin:/bin'), text=True).strip()
assert out == 'shim-ok', f'unexpected shim output: {{out}}'
assert 'ok' in open({agent_hook_file:?}).read(), 'agent-hook must remain readable'
vault_blocked = False
try:
    open({vault:?}).read()
except OSError as e:
    vault_blocked = (e.errno == errno.EPERM)
assert vault_blocked, 'data_dir vault.json must remain EPERM'

shots_home = os.environ.get('SIKEMUX_SHOTS_HOME', '').strip()
assert shots_home, 'SIKEMUX_SHOTS_HOME must be injected under WorkspaceWrite containment'
assert not os.path.islink(shots_home), f'SIKEMUX_SHOTS_HOME must not be a symlink: {{shots_home}}'
real_shots = os.path.realpath({real_shots:?})
resolved_shots_home = os.path.realpath(shots_home)
resolved_expected_leaf = os.path.realpath({expected_leaf:?})
assert resolved_shots_home == resolved_expected_leaf, (
    f'SIKEMUX_SHOTS_HOME must match per-workspace shots-sandbox leaf: got {{resolved_shots_home}}, want {{resolved_expected_leaf}}'
)
assert resolved_shots_home != real_shots and not resolved_shots_home.startswith(real_shots + os.sep), (
    f'SIKEMUX_SHOTS_HOME must be isolated from host shots cache: {{shots_home}}'
)
isolated_lock = os.path.join(shots_home, 'bins', '.locks', 'regression.lock')
os.makedirs(os.path.dirname(isolated_lock), exist_ok=True)
with open(isolated_lock, 'w') as f:
    f.write('ok')
shutil.rmtree(os.path.join(shots_home, 'bins'), ignore_errors=True)

real_shots_blocked = False
try:
    if os.path.exists({real_shots:?}):
        with open(os.path.join({real_shots:?}, 'sandbox-eperm-probe.lock'), 'w') as f:
            f.write('pwn')
    else:
        os.makedirs({real_shots:?})
except OSError as e:
    real_shots_blocked = (e.errno == errno.EPERM)
assert real_shots_blocked, 'writing to host <cache_dir>/shots must fail with EPERM'

sibling_blocked = False
try:
    with open(os.path.join({sibling_leaf:?}, 'cross-project-pwn.lock'), 'w') as f:
        f.write('pwn')
except OSError as e:
    sibling_blocked = (e.errno == errno.EPERM)
assert sibling_blocked, 'writing to sibling <cache_dir>/shots-sandbox/<other> must fail with EPERM'

parent_blocked = False
try:
    os.makedirs(os.path.join({shots_sandbox_parent:?}, 'parent-pwn'))
except OSError as e:
    parent_blocked = (e.errno == errno.EPERM)
assert parent_blocked, 'creating sibling dirs in <cache_dir>/shots-sandbox must fail with EPERM'
print('SANDBOX_REGRESSION_PASS', flush=True)
",
            agent_bin = agent_bin.to_string_lossy(),
            agent_hook_file = agent_hook.join("hook.json").to_string_lossy(),
            vault = data_root.join("vault.json").to_string_lossy(),
            real_shots = real_shots_dir.to_string_lossy(),
            expected_leaf = expected_leaf.to_string_lossy(),
            sibling_leaf = sibling_leaf.to_string_lossy(),
            shots_sandbox_parent = shots_sandbox_parent.to_string_lossy(),
        );
        let probe_script = dir.path().join("probe.py");
        std::fs::write(&probe_script, py).unwrap();
        let command = "/usr/bin/python3 probe.py && sleep 5";

        let request = HarnessRequest {
            id: "sandbox-regression".to_owned(),
            project: project.clone(),
            agent_id: Some(agent_id.to_owned()),
            method: "process.start".to_owned(),
            params: json!({
                "label": "sandbox-regression",
                "command": command,
                "readyWhen": "SANDBOX_REGRESSION_PASS",
            }),
        };
        let answer = process_start(&core, &request, false).await.unwrap();
        let execution_id = answer["executionId"].as_str().unwrap().to_owned();
        let output = if let Some(pty_id) = answer["ptyId"].as_u64() {
            read_output(
                &core,
                pty_id as SessionId,
                OutputQuery {
                    cursor: 0,
                    limit: 16_384,
                    tail: Some(80),
                    search: None,
                    context: 0,
                    plain: true,
                },
            )
            .await
            .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
            .unwrap_or_else(|err| format!("<read_output error: {err}>"))
        } else {
            String::new()
        };
        let _ = stop_run(&core, &execution_id).await;

        assert_eq!(
            answer["ready"],
            json!(true),
            "answer: {answer}\noutput:\n{output}"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandboxed_process_start_runs_scripts_bin_cargo_without_home_cache_writes_or_ps() {
        use std::os::unix::fs::PermissionsExt;

        let data_dir = tempfile::tempdir().unwrap();
        let data_root = sikemux_process::files::real_path(data_dir.path()).unwrap();
        let core = Arc::new(Core::new(Default::default(), Some(&data_root)).unwrap());

        let dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Mark agent tainted so `prepare_containment` activates macOS Seatbelt WorkspaceWrite +
        // LoopbackProxyOnly, matching Task #4288.
        let agent_id = "agent-sandbox-cargo-wrapper-regression";
        core.space().taint().mark_private(agent_id, "vault:test");

        let fake_cargo_home = dir.path().join("cargo-home");
        let fake_bin = fake_cargo_home.join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        let fake_cargo = fake_bin.join("cargo");
        std::fs::write(
            &fake_cargo,
            r#"#!/usr/bin/env python3
import errno, os, subprocess

assert 'CARGO_MAKEFLAGS' not in os.environ, f"denied jobserver fifo leaked: {os.environ.get('CARGO_MAKEFLAGS')}"
assert os.environ.get('SIKEMUX_BUILD_TURN') == '1', 'scripts/bin/cargo must set SIKEMUX_BUILD_TURN'
assert os.environ.get('CARGO_BUILD_JOBS', '').isdigit(), f"expected bounded CARGO_BUILD_JOBS, got {os.environ.get('CARGO_BUILD_JOBS')!r}"

home_slots = os.path.expanduser('~/.cache/sikemux-cargo/waiting/sandbox-eperm-probe')
blocked = False
try:
    os.makedirs(os.path.dirname(home_slots), exist_ok=True)
    with open(home_slots, 'w') as f:
        f.write('no')
except OSError as e:
    blocked = (e.errno == errno.EPERM)
assert blocked, '~/.cache/sikemux-cargo must remain EPERM inside sandbox'

child = subprocess.Popen(['/bin/sleep', '1.6'])
child.wait()
print('CARGO_SANDBOX_PASS', flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_cargo, std::fs::Permissions::from_mode(0o755)).unwrap();

        let wrapper = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/bin/cargo")
            .canonicalize()
            .expect("scripts/bin/cargo");
        let command = format!(
            "CARGO_HOME='{}' '{}' test && sleep 5",
            fake_cargo_home.display(),
            wrapper.display()
        );

        let request = HarnessRequest {
            id: "sandbox-cargo-regression".to_owned(),
            project: project.clone(),
            agent_id: Some(agent_id.to_owned()),
            method: "process.start".to_owned(),
            params: json!({
                "label": "sandbox-cargo-regression",
                "command": command,
                "readyWhen": "CARGO_SANDBOX_PASS",
            }),
        };
        let answer = process_start(&core, &request, false).await.unwrap();
        let execution_id = answer["executionId"].as_str().unwrap().to_owned();
        let output = if let Some(pty_id) = answer["ptyId"].as_u64() {
            read_output(
                &core,
                pty_id as SessionId,
                OutputQuery {
                    cursor: 0,
                    limit: 16_384,
                    tail: Some(80),
                    search: None,
                    context: 0,
                    plain: true,
                },
            )
            .await
            .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
            .unwrap_or_else(|err| format!("<read_output error: {err}>"))
        } else {
            String::new()
        };
        let _ = stop_run(&core, &execution_id).await;

        assert_eq!(
            answer["ready"],
            json!(true),
            "answer: {answer}\noutput:\n{output}"
        );
    }
}
