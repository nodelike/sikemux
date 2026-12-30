//! Tasks an agent starts, reads and stops, and telling it when one fails.

use super::*;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
pub use sikemux_calls::harness::RunSelector;

pub(crate) async fn stop_run(core: &Arc<Core>, execution_id: &str) -> Result<Run, String> {
    core.tasks().clear_uncontained_once(execution_id);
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

fn parse_loopback_ports(params: &Value) -> Result<Vec<u16>, String> {
    let Some(raw) = params.get("loopbackPorts") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = raw.as_array() else {
        return Err("loopbackPorts must be an array of 1 to 8 port numbers (1..=65535)".into());
    };
    if items.is_empty() || items.len() > 32 {
        return Err(format!(
            "loopbackPorts must contain between 1 and {} unique ports",
            super::super::tasks::MAX_LOOPBACK_PORTS
        ));
    }
    let mut ports = Vec::with_capacity(items.len());
    for item in items {
        let Some(num) = item.as_u64() else {
            return Err("loopbackPorts entries must be integers between 1 and 65535".into());
        };
        let Ok(port) = u16::try_from(num) else {
            return Err("loopbackPorts entries must be integers between 1 and 65535".into());
        };
        if port == 0 || port == 53 {
            return Err("loopbackPorts cannot include port 0 or DNS port 53".into());
        }
        ports.push(port);
    }
    ports.sort_unstable();
    ports.dedup();
    if ports.len() > super::super::tasks::MAX_LOOPBACK_PORTS {
        return Err(format!(
            "loopbackPorts must contain between 1 and {} unique ports",
            super::super::tasks::MAX_LOOPBACK_PORTS
        ));
    }
    Ok(ports)
}

fn parse_uncontained(params: &Value) -> Result<bool, String> {
    match params.get("uncontained") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err("uncontained must be a boolean".into()),
    }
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
    let (loopback_ports, uncontained) = if restart {
        (Vec::new(), false)
    } else {
        let loopback_ports = parse_loopback_ports(params)?;
        let uncontained = parse_uncontained(params)?;
        let effective_cwd = match sibling.as_deref() {
            Some(dir) => PathBuf::from(dir),
            None if params.get("processId").is_none() => match text(params, "cwd")? {
                Some(cwd) => {
                    let rel = within_project(project, cwd);
                    let validated = command_cwd(Some(&rel))?;
                    if validated.is_empty() {
                        PathBuf::from(project)
                    } else {
                        Path::new(project).join(validated)
                    }
                }
                None => PathBuf::from(project),
            },
            None => PathBuf::from(project),
        };
        let command = text(params, "command")?;
        super::super::tasks::validate_containment_request(
            core,
            &effective_cwd,
            agent_id,
            command,
            &loopback_ports,
            uncontained,
        )?;
        (loopback_ports, uncontained)
    };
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
                let needs_upgrade = (uncontained && !active.uncontained)
                    || (!active.uncontained
                        && loopback_ports
                            .iter()
                            .any(|port| !active.loopback_ports.contains(port)));
                if !needs_upgrade {
                    let execution_id = active.execution_id.clone();
                    state
                        .runs
                        .remember_key(project, key, &task_id, &execution_id)?;
                    return Ok(Begun::Existing(execution_id));
                }
            }
        }
        let previous = if restart {
            state.runs.latest(project, &task_id)
        } else if let Some(active) = state.runs.active(project, &task_id) {
            Some(active)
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
        run.loopback_ports = loopback_ports;
        run.uncontained = uncontained;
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
    sikemux_base::runtime::spawn_task(async move {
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
        let mut fields = json!({});
        if matches!(run.status, RunStatus::Failed | RunStatus::Completed) {
            if let Some(hint) = loopback_eperm_note_for_run(core, &run).await {
                set_param(&mut fields, "note", hint.into());
            }
        }
        return Ok(with_fields(core, &run, fields));
    };
    let ready = output_appears(core, project, execution_id, &pattern, until).await?;
    let latest = harness.read(|state| state.run(project, execution_id))?;
    Ok(if ready || latest.status != RunStatus::Running {
        let mut fields = json!({ "ready": ready });
        if !ready && matches!(latest.status, RunStatus::Failed | RunStatus::Completed) {
            if let Some(hint) = loopback_eperm_note_for_run(core, &latest).await {
                set_param(&mut fields, "note", hint.into());
            }
        }
        with_fields(core, &latest, fields)
    } else {
        let note = match loopback_eperm_note_for_run(core, &latest).await {
            Some(hint) => format!("{NOT_READY_NOTE} {hint}"),
            None => NOT_READY_NOTE.to_owned(),
        };
        with_fields(core, &latest, json!({ "ready": false, "note": note }))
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
        if let Some(tail) = failed_run_tail(&core, run.pty_id).await {
            if let Some(held) = port_holders(&core, &run, &tail).await {
                text.push(' ');
                text.push_str(&held);
            }
            if let Some(hint) = loopback_eperm_note_for_output(
                &core,
                &run.project,
                Some(&run.agent_id),
                run.pty_id,
                &tail,
            )
            .await
            {
                text.push(' ');
                text.push_str(&hint);
            }
        }
        let _ = super::super::messages::from_sikemux(&core, run.agent_id, text).await;
    });
}

async fn failed_run_tail(core: &Core, pty_id: SessionId) -> Option<String> {
    let query = OutputQuery {
        cursor: 0,
        limit: 8192,
        tail: Some(40),
        search: None,
        context: 0,
        plain: true,
    };
    let tail = read_output(core, pty_id, query).await.ok()?;
    Some(String::from_utf8_lossy(&tail.bytes).into_owned())
}

/// When a run died because its port was taken, says what in the project listens on which
/// port, so the agent uses that server or stops it rather than guessing another port.
pub(super) async fn port_holders(core: &Arc<Core>, run: &FailedRun, tail: &str) -> Option<String> {
    let tail = tail.to_lowercase();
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

pub(super) async fn loopback_eperm_note_for_run(core: &Core, run: &Run) -> Option<String> {
    let pty_id = run.pty_id?;
    core.session(pty_id)?.owner().loopback_containment?;
    let tail = failed_run_tail(core, pty_id).await?;
    loopback_eperm_note_for_output(core, &run.project, run.agent_id.as_deref(), pty_id, &tail).await
}

/// Returns an actionable containment hint when a sandboxed run's output hits loopback `EPERM`
/// or Turbopack's child-worker ephemeral loopback IPC failure.
pub(super) async fn loopback_eperm_note_for_output(
    core: &Core,
    project: &str,
    agent_id: Option<&str>,
    pty_id: SessionId,
    output: &str,
) -> Option<String> {
    let containment = core.session(pty_id)?.owner().loopback_containment?;
    let turbopack_blocked = detect_turbopack_worker_ipc_block(output);
    let mut notes = Vec::new();
    match containment {
        super::super::prepare::LoopbackContainment::DenyAll => {
            if has_network_eperm(output) {
                notes.push(
                    "Offline sandbox containment (DenyAll) blocked network access (EPERM) per organization policy."
                        .to_owned(),
                );
            }
            if turbopack_blocked {
                notes.push(
                    "Offline sandbox containment (DenyAll) blocked Next.js Turbopack's child Node worker loopback IPC per organization policy. Use `next dev --webpack` / `next build --webpack`, or set `experimental: { turbopackPluginRuntimeStrategy: 'workerThreads' }` in `next.config.*`."
                        .to_owned(),
                );
            }
        }
        super::super::prepare::LoopbackContainment::LoopbackProxyOnlyStrict => {
            if let Some(blocked_port) = detect_loopback_connect_eperm(output) {
                let target = blocked_port.map_or_else(
                    || "localhost".to_owned(),
                    |port| format!("localhost:{port}"),
                );
                notes.push(format!(
                    "Strict loopback containment blocked outbound TCP to {target} (EPERM) in this read-only or external-chat sandbox session; local services cannot be reached over loopback TCP here."
                ));
            }
            if turbopack_blocked {
                notes.push(
                    "Strict loopback containment blocked Next.js Turbopack's child Node worker from connecting to its parent's ephemeral localhost TCP port. Use `next dev --webpack` / `next build --webpack`, or set `experimental: { turbopackPluginRuntimeStrategy: 'workerThreads' }` in `next.config.*`."
                        .to_owned(),
                );
            }
        }
        super::super::prepare::LoopbackContainment::LoopbackProxyOnly => {
            if let Some(blocked_port) = detect_loopback_connect_eperm(output) {
                if let Some(port) = blocked_port {
                    if let Some(label) =
                        project_task_listening_on_port(core, project, agent_id, port).await
                    {
                        notes.push(format!(
                            "Loopback containment blocked outbound TCP to localhost:{port} (EPERM) because process \"{label}\" was not listening on port {port} yet when this run started. \"{label}\" is now listening on port {port}: call process_restart (or process_start with the same label) so this process picks it up, or connect via a Unix domain socket inside the workspace or /tmp."
                        ));
                    } else {
                        notes.push(format!(
                            "Loopback containment blocked outbound TCP to localhost:{port} (EPERM). To reach a host localhost service (such as Docker/OrbStack Postgres), re-run process_start with loopbackPorts: [{port}] for one-tap approval (saved for this project; the process stays inside the sandbox). Otherwise, start the DB/API in its own process_start with readyWhen before starting the app, use a worktree checkout's reserved ports ($SIKEMUX_PORT), or connect via a Unix domain socket inside the workspace or /tmp (sikemux.json `ports` do not open host loopback ports on main)."
                        ));
                    }
                } else {
                    notes.push(
                        "Loopback containment blocked an outbound localhost TCP connection (EPERM). To reach a host localhost service (such as Docker/OrbStack Postgres), re-run process_start with loopbackPorts: [<port>] for one-tap approval (saved for this project; the process stays inside the sandbox). Otherwise, start the DB/API in its own process_start with readyWhen before starting the app, use a worktree checkout's reserved ports ($SIKEMUX_PORT), or connect via a Unix domain socket inside the workspace or /tmp (sikemux.json `ports` do not open host loopback ports on main)."
                            .to_owned(),
                    );
                }
            }
            if turbopack_blocked {
                notes.push(
                    "Loopback containment likely blocked Next.js Turbopack's child Node worker from connecting to its parent's ephemeral localhost TCP port (Seatbelt fixes allowed loopback ports at launch, so child-process ephemeral loopback TCP fails before connecting). Prefer `next dev --webpack` / `next build --webpack` (stays inside the sandbox) or set `experimental: { turbopackPluginRuntimeStrategy: 'workerThreads' }` in `next.config.*`, or re-run process_start with `uncontained: true` to ask the person for a one-tap uncontained launch (one-time approval, never saved)."
                        .to_owned(),
                );
            }
        }
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

async fn project_task_listening_on_port(
    core: &Core,
    project: &str,
    agent_id: Option<&str>,
    port: u16,
) -> Option<String> {
    let listeners = match core.arc() {
        Some(arc) => blocking(move || Ok(super::super::ports::listening_now(&arc)))
            .await
            .ok()?,
        None => super::super::ports::listening_now(core),
    };
    let target_project =
        sikemux_process::files::real_path(project).unwrap_or_else(|_| PathBuf::from(project));
    listeners.into_iter().find_map(|listener| {
        if listener.port != port {
            return None;
        }
        let reachable_on_loopback = listener
            .address
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
        if !reachable_on_loopback {
            return None;
        }
        let super::super::ports::PortOwner::Task {
            label,
            agent_id: owner_agent,
            ..
        } = listener.owner
        else {
            return None;
        };
        if let Some(caller) = agent_id {
            if owner_agent.as_deref().is_some_and(|owner| owner != caller) {
                return None;
            }
        }
        let listener_project = listener.project?;
        let listener_real = sikemux_process::files::real_path(&listener_project)
            .unwrap_or_else(|_| PathBuf::from(&listener_project));
        (listener_real == target_project).then_some(label)
    })
}

fn contains_word(haystack: &str, word: &str) -> bool {
    haystack.match_indices(word).any(|(idx, _)| {
        let before = haystack
            .get(..idx)
            .and_then(|s| s.chars().next_back())
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = haystack
            .get(idx + word.len()..)
            .and_then(|s| s.chars().next())
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        before && after
    })
}

fn line_has_eperm(lower: &str) -> bool {
    lower.contains("operation not permitted") || contains_word(lower, "eperm")
}

fn has_network_eperm(output: &str) -> bool {
    let lines: Vec<&str> = output.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if !line_has_eperm(&line.to_ascii_lowercase()) {
            continue;
        }
        let start = idx.saturating_sub(2);
        let end = (idx + 3).min(lines.len());
        let window = lines
            .get(start..end)
            .unwrap_or_default()
            .join("\n")
            .to_ascii_lowercase();
        if has_ipv4_loopback_token(&window)
            || [
                "connect",
                "dial",
                "socket",
                "bind",
                "listen",
                "::1",
                "localhost",
                "tcp",
                "udp",
            ]
            .iter()
            .any(|cue| window.contains(cue))
        {
            return true;
        }
    }
    false
}

/// Detects Next.js Turbopack's child Node worker failing before connecting back to its parent's
/// ephemeral loopback TCP listener (the child exits silently on Seatbelt `EPERM`).
pub(super) fn detect_turbopack_worker_ipc_block(output: &str) -> bool {
    output
        .to_ascii_lowercase()
        .contains("node process exited before we could connect to it")
}

/// Detects loopback `connect` `EPERM` errors in process output and extracts the blocked port when present.
pub(super) fn detect_loopback_connect_eperm(output: &str) -> Option<Option<u16>> {
    let lines: Vec<&str> = output.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let lower_line = line.to_ascii_lowercase();
        if !line_has_eperm(&lower_line) {
            continue;
        }
        if let Some(port) = match_loopback_window(&lower_line) {
            return Some(port);
        }
        let start = idx.saturating_sub(2);
        let end = (idx + 3).min(lines.len());
        let window = lines
            .get(start..end)
            .unwrap_or_default()
            .join("\n")
            .to_ascii_lowercase();
        if let Some(port) = match_loopback_window(&window) {
            return Some(port);
        }
    }
    None
}

fn match_loopback_window(lower: &str) -> Option<Option<u16>> {
    let has_ipv4_loopback = has_ipv4_loopback_token(lower);
    let has_ipv6_loopback = has_ipv6_loopback_token(lower);
    let has_localhost = contains_word(lower, "localhost");
    if !has_ipv4_loopback && !has_ipv6_loopback && !has_localhost {
        return None;
    }
    let has_connect_cue = contains_word(lower, "dial")
        || contains_word(lower, "tcp")
        || [
            "connect",
            "socket",
            "urlopen",
            "postgres://",
            "postgresql://",
            "redis://",
            "mysql://",
            "mongodb://",
        ]
        .iter()
        .any(|cue| lower.contains(cue));
    if !has_connect_cue {
        return None;
    }
    Some(extract_loopback_port(lower))
}

fn ipv4_loopback_spans(lower: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for (idx, _) in lower.match_indices("127.") {
        let before_ok = lower
            .get(..idx)
            .and_then(|s| s.chars().next_back())
            .is_none_or(|c| !c.is_ascii_digit() && c != '.');
        if !before_ok {
            continue;
        }
        let mut pos = idx + 4;
        let mut valid = true;
        for octet_idx in 0..3 {
            let rest = lower.get(pos..).unwrap_or_default();
            let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_len == 0 || digits_len > 3 {
                valid = false;
                break;
            }
            if rest
                .get(..digits_len)
                .and_then(|s| s.parse::<u8>().ok())
                .is_none()
            {
                valid = false;
                break;
            }
            pos += digits_len;
            if octet_idx < 2 {
                if lower.as_bytes().get(pos) != Some(&b'.') {
                    valid = false;
                    break;
                }
                pos += 1;
            }
        }
        if !valid {
            continue;
        }
        let after_ok = lower
            .get(pos..)
            .and_then(|s| s.chars().next())
            .is_none_or(|c| !c.is_ascii_digit() && c != '.');
        if after_ok {
            spans.push((idx, pos));
        }
    }
    spans
}

fn has_ipv4_loopback_token(lower: &str) -> bool {
    !ipv4_loopback_spans(lower).is_empty()
}

fn has_ipv6_loopback_token(lower: &str) -> bool {
    lower.match_indices("::1").any(|(idx, _)| {
        let before = lower
            .get(..idx)
            .and_then(|s| s.chars().next_back())
            .is_none_or(|c| !c.is_ascii_hexdigit() && c != ':');
        let after = lower
            .get(idx + 3..)
            .and_then(|s| s.chars().next())
            .is_none_or(|c| !c.is_ascii_hexdigit());
        before && after
    })
}

fn extract_loopback_port(lower: &str) -> Option<u16> {
    for (_, end) in ipv4_loopback_spans(lower) {
        if let Some(after_colon) = lower.get(end..).and_then(|s| s.strip_prefix(':')) {
            if let Some(port) = parse_leading_port(after_colon) {
                return Some(port);
            }
        }
    }
    for prefix in ["[::1]:", "::1:", "localhost:"] {
        if let Some(port) = port_after_prefix(lower, prefix) {
            return Some(port);
        }
    }
    for prefix in ["port ", "port:", "port="] {
        if let Some(port) = port_after_prefix(lower, prefix) {
            return Some(port);
        }
    }
    // Python socket tuple syntax: `('127.0.0.1', 5461)`, `('127.0.0.11', 5433)`, or `("localhost", 5461)`.
    for (_, end) in ipv4_loopback_spans(lower) {
        if let Some(port) = parse_tuple_port(lower.get(end..).unwrap_or_default()) {
            return Some(port);
        }
    }
    for host in ["::1", "localhost"] {
        for (idx, _) in lower.match_indices(host) {
            if let Some(port) = parse_tuple_port(lower.get(idx + host.len()..).unwrap_or_default())
            {
                return Some(port);
            }
        }
    }
    None
}

fn parse_leading_port(text: &str) -> Option<u16> {
    let digits: String = text
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u16>().ok().filter(|port| *port > 0)
}

fn parse_tuple_port(after: &str) -> Option<u16> {
    let rest = after
        .trim_start_matches(['\'', '"', ']', ' '])
        .strip_prefix(',')?;
    parse_leading_port(rest)
}

fn port_after_prefix(lower: &str, prefix: &str) -> Option<u16> {
    for (idx, _) in lower.match_indices(prefix) {
        if !prefix_boundary_ok(lower, idx, prefix) {
            continue;
        }
        if let Some(port) = parse_leading_port(lower.get(idx + prefix.len()..).unwrap_or_default())
        {
            return Some(port);
        }
    }
    None
}

fn prefix_boundary_ok(lower: &str, idx: usize, prefix: &str) -> bool {
    let prev = lower.get(..idx).and_then(|s| s.chars().next_back());
    match prefix {
        "[::1]:" => true,
        "::1:" => prev.is_none_or(|c| !c.is_ascii_hexdigit() && c != ':'),
        _ => prev.is_none_or(|c| !c.is_ascii_alphanumeric()),
    }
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

        let wrapper = sikemux_process::files::real_path(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/bin/cargo"),
        )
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

    #[test]
    fn detect_loopback_connect_eperm_parses_real_client_errors_and_ignores_unrelated_eperm() {
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM 127.0.0.1:5461"),
            Some(Some(5461))
        );
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM ::1:5461"),
            Some(Some(5461))
        );
        assert_eq!(
            detect_loopback_connect_eperm("dial tcp [::1]:6379: connect: operation not permitted"),
            Some(Some(6379))
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "psql: error: connection to server at \"127.0.0.1\", port 5461 failed: Operation not permitted"
            ),
            Some(Some(5461))
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "curl: (7) Failed to connect to localhost port 8080 after 0 ms: Operation not permitted"
            ),
            Some(Some(8080))
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "Traceback:\n  sock.connect(('127.0.0.1', 5461))\nPermissionError: [Errno 1] Operation not permitted"
            ),
            Some(Some(5461))
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "connect to 127.0.0.1 failed, 1 retry left: Operation not permitted"
            ),
            Some(None)
        );
        // Word boundary before `port `: words like `report 42` / `export=8080` must not parse as ports.
        assert_eq!(
            detect_loopback_connect_eperm(
                "connect to 127.0.0.1 failed (report 42, export=8080, transport: 99): Operation not permitted"
            ),
            Some(None)
        );
        // Negative cases: filesystem EPERM (even near a server listen banner), external IP EPERM,
        // non-EPERM connection errors.
        assert_eq!(
            detect_loopback_connect_eperm("open '/Users/me/.ssh/id_rsa': Operation not permitted"),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "Listening on 127.0.0.1:3000\nopen '/Users/me/.ssh/id_rsa': Operation not permitted"
            ),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "Server listening at http://localhost:3000\nchmod '/etc/hosts': Operation not permitted"
            ),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "Listening on [::1]:8080\nPermissionError: [Errno 1] Operation not permitted: '/etc/shadow'"
            ),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm("open '/tmp/localhost.txt': Operation not permitted"),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM 1.1.1.1:80"),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect ECONNREFUSED 127.0.0.1:5461"),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandboxed_process_start_connects_to_sibling_task_and_checkout_ports_while_blocking_host_and_other_projects(
    ) {
        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let project_dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(project_dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let other_project_dir = tempfile::tempdir().unwrap();
        let other_project = sikemux_process::files::real_path(other_project_dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let agent_id = "agent-sandbox-app-db";
        let other_agent_id = "agent-sandbox-other";
        core.space().taint().mark_private(agent_id, "vault:test");
        core.space()
            .taint()
            .mark_private(other_agent_id, "vault:test");

        // 1. Bind an unrelated host loopback listener (must stay blocked with EPERM).
        let host_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host_port = host_listener.local_addr().unwrap().port();

        // 2. Start a sibling HTTP server in the SAME project under the same agent.
        let db_script = project_dir.path().join("db_server.py");
        std::fs::write(
            &db_script,
            "\
import http.server, socketserver
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'db-ok')
    def log_message(self, *args):
        pass
srv = socketserver.TCPServer(('127.0.0.1', 0), Handler)
port = srv.server_address[1]
open('db.port', 'w').write(str(port))
print(f'DB_READY={port}', flush=True)
srv.serve_forever()
",
        )
        .unwrap();
        let db_answer = process_start(
            &core,
            &HarnessRequest {
                id: "db-start".to_owned(),
                project: project.clone(),
                agent_id: Some(agent_id.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "local-db",
                    "command": "/usr/bin/python3 db_server.py",
                    "readyWhen": "DB_READY=",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(db_answer["ready"], json!(true), "db_answer: {db_answer}");
        let db_exec_id = db_answer["executionId"].as_str().unwrap().to_owned();
        let db_port: u16 = std::fs::read_to_string(project_dir.path().join("db.port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // 3. Start a managed server in a DIFFERENT project (must stay blocked with EPERM).
        let other_script = other_project_dir.path().join("other_server.py");
        std::fs::write(
            &other_script,
            "\
import socket, time
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.bind(('127.0.0.1', 0))
s.listen(5)
port = s.getsockname()[1]
open('other.port', 'w').write(str(port))
print(f'OTHER_READY={port}', flush=True)
time.sleep(30)
",
        )
        .unwrap();
        let other_answer = process_start(
            &core,
            &HarnessRequest {
                id: "other-start".to_owned(),
                project: other_project.clone(),
                agent_id: Some(agent_id.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "other-project-srv",
                    "command": "/usr/bin/python3 other_server.py",
                    "readyWhen": "OTHER_READY=",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            other_answer["ready"],
            json!(true),
            "other_answer: {other_answer}"
        );
        let other_exec_id = other_answer["executionId"].as_str().unwrap().to_owned();
        let other_port: u16 = std::fs::read_to_string(other_project_dir.path().join("other.port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // 4. Start a managed server by a DIFFERENT agent in the SAME project (must stay blocked).
        let peer_script = project_dir.path().join("peer_server.py");
        std::fs::write(
            &peer_script,
            "\
import socket, time
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.bind(('127.0.0.1', 0))
s.listen(5)
port = s.getsockname()[1]
open('peer.port', 'w').write(str(port))
print(f'PEER_READY={port}', flush=True)
time.sleep(30)
",
        )
        .unwrap();
        let peer_answer = process_start(
            &core,
            &HarnessRequest {
                id: "peer-start".to_owned(),
                project: project.clone(),
                agent_id: Some(other_agent_id.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "peer-agent-srv",
                    "command": "/usr/bin/python3 peer_server.py",
                    "readyWhen": "PEER_READY=",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            peer_answer["ready"],
            json!(true),
            "peer_answer: {peer_answer}"
        );
        let peer_exec_id = peer_answer["executionId"].as_str().unwrap().to_owned();
        let peer_port: u16 = std::fs::read_to_string(project_dir.path().join("peer.port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // 5. Reserve a worktree checkout port block for `project`, and occupy one port in that
        //    block with an unrelated host listener so we verify hijack protection too.
        use crate::server::repo_state::RepoParts;
        let held = core
            .ports()
            .blocks
            .reserve(
                Path::new(&project),
                Path::new(&project),
                "feature/app-db",
                crate::server::ports::in_use,
                |_| false,
            )
            .unwrap();
        let free_checkout_port = held.first_port;
        let hijacked_checkout_port = held.first_port + 1;
        let _hijacked_listener =
            std::net::TcpListener::bind(("127.0.0.1", hijacked_checkout_port)).unwrap();

        // 6. Start the sandboxed app process: verify sanctioned paths SUCCEED and all
        //    non-sanctioned paths FAIL CLOSED with EPERM.
        let app_script = project_dir.path().join("app_probe.py");
        std::fs::write(
            &app_script,
            format!(
                "\
import errno, os, socket, threading, urllib.request

# 6a. Raw TCP and HTTP (via NO_PROXY) to sibling local-db process must SUCCEED.
s = socket.create_connection(('127.0.0.1', {db_port}), timeout=3)
s.close()
with urllib.request.urlopen('http://127.0.0.1:{db_port}/health', timeout=3) as resp:
    assert resp.read() == b'db-ok', 'unexpected HTTP response from sibling task'

# 6b. Binding and connecting to an unheld port in this checkout's reserved port block AFTER
#     launch must SUCCEED (covers same-process bind+connect and concurrent startup).
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(('127.0.0.1', {free_checkout_port}))
srv.listen(1)
def accept_one():
    conn, _ = srv.accept()
    conn.sendall(b'checkout-ok')
    conn.close()
t = threading.Thread(target=accept_one, daemon=True)
t.start()
c = socket.create_connection(('127.0.0.1', {free_checkout_port}), timeout=3)
assert c.recv(32) == b'checkout-ok'
c.close()
srv.close()

# 6c. Unix domain socket IPC inside workspace must SUCCEED.
sock_path = os.path.join(os.getcwd(), 'local.sock')
if os.path.exists(sock_path):
    os.unlink(sock_path)
us = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
us.bind(sock_path)
us.listen(1)
def accept_unix():
    conn, _ = us.accept()
    conn.sendall(b'unix-ok')
    conn.close()
ut = threading.Thread(target=accept_unix, daemon=True)
ut.start()
uc = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
uc.connect(sock_path)
assert uc.recv(32) == b'unix-ok'
uc.close()
us.close()

# 6d. Unrelated host port, hijacked checkout port, other-project task port, other-agent task
#     port, and direct external egress MUST ALL FAIL with EPERM.
for label, host, port in [
    ('host', '127.0.0.1', {host_port}),
    ('hijacked_checkout', '127.0.0.1', {hijacked_checkout_port}),
    ('other_project', '127.0.0.1', {other_port}),
    ('other_agent', '127.0.0.1', {peer_port}),
    ('external', '1.1.1.1', 80),
]:
    probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    probe.settimeout(2)
    blocked = False
    try:
        probe.connect((host, port))
    except OSError as e:
        blocked = (e.errno == errno.EPERM)
    finally:
        probe.close()
    assert blocked, f'{{label}} ({{host}}:{{port}}) must fail with EPERM'

print('APP_DB_CONTAINMENT_PASS', flush=True)
"
            ),
        )
        .unwrap();

        let app_answer = process_start(
            &core,
            &HarnessRequest {
                id: "app-start".to_owned(),
                project: project.clone(),
                agent_id: Some(agent_id.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "app-probe",
                    "command": "/usr/bin/python3 app_probe.py && sleep 5",
                    "readyWhen": "APP_DB_CONTAINMENT_PASS",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let app_exec_id = app_answer["executionId"].as_str().unwrap().to_owned();
        if app_answer["ready"] != json!(true) {
            let read_out = super::process_read(
                &core,
                &HarnessRequest {
                    id: "app-read".to_owned(),
                    project: project.clone(),
                    agent_id: Some(agent_id.to_owned()),
                    method: "process.read".to_owned(),
                    params: json!({ "executionId": app_exec_id }),
                },
            )
            .await
            .unwrap();
            panic!("app_probe failed: answer={app_answer} output={read_out}");
        }

        // 7. ExternalChatTaint must NEVER receive workspace loopback port access even after
        //    human trust approval (defense-in-depth fail-closed containment).
        let ext_agent = "agent-sandbox-external-a2a";
        core.space().taint().mark_external_chat(
            ext_agent,
            crate::server::space::taint::ExternalChatTaint {
                scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
                org_id: "org-test".into(),
                project_scope: project.clone(),
                bound_folder: project.clone(),
                thread_id: "thread-1".into(),
                peer_member: "peer@example".into(),
                marked_at: 1,
                permanent: true,
                trust_level: None,
            },
        );
        let ext_script = project_dir.path().join("ext_probe.py");
        std::fs::write(
            &ext_script,
            format!(
                "\
import errno, socket
for label, port in [('sibling_task', {db_port}), ('checkout_block', {free_checkout_port})]:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(2)
    try:
        s.connect(('127.0.0.1', port))
        raise AssertionError(f'ExternalChatTaint must not connect to {{label}} port {{port}}')
    except OSError as e:
        assert e.errno == errno.EPERM, f'expected EPERM on {{label}}, got {{e}}'
    finally:
        s.close()
print('EXT_BLOCKED_OK', flush=True)
"
            ),
        )
        .unwrap();
        let ext_answer = process_start(
            &core,
            &HarnessRequest {
                id: "ext-start".to_owned(),
                project: project.clone(),
                agent_id: Some(ext_agent.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "ext-probe",
                    "command": "/usr/bin/python3 ext_probe.py && sleep 5",
                    "readyWhen": "EXT_BLOCKED_OK",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let ext_exec_id = ext_answer["executionId"].as_str().unwrap().to_owned();
        if ext_answer["status"] == json!("awaiting-trust") {
            let ask = crate::server::tasks::asks(&core)
                .into_iter()
                .find(|ask| ask.execution_id.as_deref() == Some(ext_exec_id.as_str()))
                .expect("expected pending trust ask for ExternalChatTaint run");
            crate::server::tasks::answer_trust(&core, &ask.id, true, None).unwrap();
            let until = Instant::now() + START_BUDGET;
            loop {
                let mut changed = core.harness().changes.subscribe();
                let run = core
                    .harness()
                    .read(|state| state.run(&project, &ext_exec_id))
                    .unwrap();
                if run.status != RunStatus::AwaitingTrust || Instant::now() >= until {
                    break;
                }
                let _ = tokio::time::timeout(Duration::from_millis(200), changed.changed()).await;
            }
            let ready = output_appears(&core, &project, &ext_exec_id, "EXT_BLOCKED_OK", until)
                .await
                .unwrap();
            if !ready {
                let read_out = super::process_read(
                    &core,
                    &HarnessRequest {
                        id: "ext-read".to_owned(),
                        project: project.clone(),
                        agent_id: Some(ext_agent.to_owned()),
                        method: "process.read".to_owned(),
                        params: json!({ "executionId": ext_exec_id }),
                    },
                )
                .await
                .unwrap();
                panic!("expected EXT_BLOCKED_OK after trust approval; read={read_out}");
            }
        } else {
            assert_eq!(ext_answer["ready"], json!(true), "ext_answer: {ext_answer}");
        }
        let ext_pty_id = core
            .harness()
            .run_of(&ext_exec_id)
            .and_then(|run| run.pty_id)
            .expect("ext-probe pty_id");
        let strict_hint = loopback_eperm_note_for_output(
            &core,
            &project,
            Some(ext_agent),
            ext_pty_id,
            &format!("Error: connect EPERM 127.0.0.1:{db_port}"),
        )
        .await
        .expect("strict containment should still explain loopback EPERM");
        assert!(
            strict_hint.contains("Strict loopback containment"),
            "{strict_hint}"
        );
        assert!(
            !strict_hint.contains("process_restart"),
            "strict containment must not falsely suggest process_restart: {strict_hint}"
        );

        let _ = stop_run(&core, &ext_exec_id).await;
        let _ = stop_run(&core, &app_exec_id).await;
        let _ = stop_run(&core, &peer_exec_id).await;
        let _ = stop_run(&core, &other_exec_id).await;
        let _ = stop_run(&core, &db_exec_id).await;
        drop(host_listener);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn process_read_and_process_start_enrich_loopback_eperm_only_when_sandboxed() {
        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let project_dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(project_dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let host_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let blocked_port = host_listener.local_addr().unwrap().port();

        let tainted_agent = "agent-sandbox-eperm-hint";
        core.space()
            .taint()
            .mark_private(tainted_agent, "vault:test");

        let probe_script = project_dir.path().join("eperm_fail.py");
        std::fs::write(
            &probe_script,
            format!(
                "\
import socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
try:
    s.connect(('127.0.0.1', {blocked_port}))
except OSError:
    print('Error: connect EPERM 127.0.0.1:{blocked_port}', flush=True)
    sys.exit(1)
"
            ),
        )
        .unwrap();

        let start_answer = process_start(
            &core,
            &HarnessRequest {
                id: "eperm-start".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "eperm-client",
                    "command": "/usr/bin/python3 eperm_fail.py",
                    "readyWhen": "NEVER_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let exec_id = start_answer["executionId"].as_str().unwrap().to_owned();
        let start_note = start_answer["note"].as_str().unwrap_or_default();
        assert!(
            start_note.contains(&format!("localhost:{blocked_port}"))
                && start_note.contains("Unix domain socket")
                && start_note.contains("process_start"),
            "expected actionable loopback containment note on process_start, got: {start_answer}"
        );

        let read_answer = super::process_read(
            &core,
            &HarnessRequest {
                id: "eperm-read".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.read".to_owned(),
                params: json!({ "executionId": exec_id }),
            },
        )
        .await
        .unwrap();
        let read_note = read_answer["note"].as_str().unwrap_or_default();
        assert!(
            read_note.contains(&format!("localhost:{blocked_port}"))
                && read_note.contains("Unix domain socket")
                && read_note.contains("readyWhen"),
            "expected actionable loopback containment note on process_read, got: {read_answer}"
        );

        // Unsandboxed run printing the same string must NOT receive a false-positive sandbox note.
        let clean_start = process_start(
            &core,
            &HarnessRequest {
                id: "clean-start".to_owned(),
                project: project.clone(),
                agent_id: None,
                method: "process.start".to_owned(),
                params: json!({
                    "label": "unsandboxed-client",
                    "command": format!("echo 'Error: connect EPERM 127.0.0.1:{blocked_port}'; exit 1"),
                    "readyWhen": "NEVER_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let clean_exec_id = clean_start["executionId"].as_str().unwrap().to_owned();
        assert!(
            clean_start.get("note").is_none(),
            "unsandboxed run must not emit containment note on process_start: {clean_start}"
        );
        let clean_read = super::process_read(
            &core,
            &HarnessRequest {
                id: "clean-read".to_owned(),
                project: project.clone(),
                agent_id: None,
                method: "process.read".to_owned(),
                params: json!({ "executionId": clean_exec_id }),
            },
        )
        .await
        .unwrap();
        assert!(
            clean_read.get("note").is_none(),
            "unsandboxed run must not emit containment note on process_read: {clean_read}"
        );

        // When a sibling project task later binds the port that previously failed, process_read
        // tells the agent the sibling process is now listening and suggests process_restart.
        drop(host_listener);
        let late_db = project_dir.path().join("late_db.py");
        std::fs::write(
            &late_db,
            format!(
                "\
import socket, time
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(('127.0.0.1', {blocked_port}))
s.listen(5)
print('LATE_DB_READY', flush=True)
time.sleep(30)
"
            ),
        )
        .unwrap();
        let late_db_start = process_start(
            &core,
            &HarnessRequest {
                id: "late-db-start".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "late-db",
                    "command": "/usr/bin/python3 late_db.py",
                    "readyWhen": "LATE_DB_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let late_db_exec_id = late_db_start["executionId"].as_str().unwrap().to_owned();
        assert_eq!(late_db_start["ready"], json!(true));

        let reread = super::process_read(
            &core,
            &HarnessRequest {
                id: "eperm-reread".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.read".to_owned(),
                params: json!({ "executionId": exec_id }),
            },
        )
        .await
        .unwrap();
        let reread_note = reread["note"].as_str().unwrap_or_default();
        assert!(
            reread_note.contains("late-db") && reread_note.contains("process_restart"),
            "expected restart hint once sibling task owns the port, got: {reread}"
        );

        let _ = stop_run(&core, &late_db_exec_id).await;
    }

    #[test]
    fn detect_loopback_connect_eperm_supports_ipv4_loopback_aliases_and_rejects_invalid_ips() {
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM 127.0.0.11:5433"),
            Some(Some(5433))
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "Traceback:\n  sock.connect(('127.0.0.11', 3000))\nPermissionError: [Errno 1] Operation not permitted"
            ),
            Some(Some(3000))
        );
        assert_eq!(
            detect_loopback_connect_eperm(
                "psql: error: connection to server at \"127.0.0.11\", port 5433 failed: Operation not permitted"
            ),
            Some(Some(5433))
        );
        assert_eq!(
            detect_loopback_connect_eperm("dial tcp 127.255.255.254:8080: operation not permitted"),
            Some(Some(8080))
        );
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM 127.0.0.999:5433"),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM 127.0.0.1.2:5433"),
            None
        );
        assert_eq!(
            detect_loopback_connect_eperm("Error: connect EPERM 10.127.0.0.1:5433"),
            None
        );
    }

    #[test]
    fn detect_turbopack_worker_ipc_block_matches_postcss_child_exit_and_ignores_normal_output() {
        assert!(detect_turbopack_worker_ipc_block(
            "Error: PostCssTransformedAsset: node process exited before we could connect to it with exit status: 0"
        ));
        assert!(detect_turbopack_worker_ipc_block(
            "  ▲ Next.js 16.1.0 (Turbopack)\n  - Local: http://localhost:3000\n  - Network: http://127.0.0.11:3000\nCaused by: node process exited before we could connect to it with exit status: 0"
        ));
        assert!(!detect_turbopack_worker_ipc_block(
            "  ▲ Next.js 16.1.0 (Turbopack)\n  ✓ Ready in 840ms"
        ));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandboxed_process_start_keeps_ephemeral_child_ipc_and_sikemux_json_ports_contained_and_explains_turbopack(
    ) {
        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let project_dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(project_dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let tainted_agent = "agent-sandbox-turbopack-regression";
        core.space()
            .taint()
            .mark_private(tainted_agent, "vault:test");

        // 1. Parent binds an ephemeral loopback port (127.0.0.1:0) and spawns a child worker that
        //    attempts to connect back, mirroring Next.js 16 Turbopack's PostCSS pool. Seatbelt
        //    must keep blocking the unknown ephemeral port with EPERM, and Sikemux must surface an
        //    actionable Turbopack note even though the child exits silently with status 0.
        let turbo_script = project_dir.path().join("turbopack_ipc_probe.py");
        std::fs::write(
            &turbo_script,
            "\
import errno, socket, subprocess, sys
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.bind(('127.0.0.1', 0))
srv.listen(1)
port = srv.getsockname()[1]
child_code = f'''
import errno, socket, sys
c = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
c.settimeout(2)
try:
    c.connect(('127.0.0.1', {port}))
    sys.exit(2)
except OSError as e:
    sys.exit(0 if e.errno == errno.EPERM else 3)
'''
proc = subprocess.run([sys.executable, '-c', child_code], check=False)
srv.close()
assert proc.returncode == 0, f'child ephemeral loopback connect must fail with EPERM (rc={{proc.returncode}})'
print('Error: PostCssTransformedAsset: node process exited before we could connect to it with exit status: 0', flush=True)
sys.exit(1)
",
        )
        .unwrap();

        let turbo_start = process_start(
            &core,
            &HarnessRequest {
                id: "turbopack-start".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "label": "next-dev-probe",
                    "command": "/usr/bin/python3 turbopack_ipc_probe.py",
                    "readyWhen": "NEVER_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let turbo_exec_id = turbo_start["executionId"].as_str().unwrap().to_owned();
        let start_note = turbo_start["note"].as_str().unwrap_or_default();
        assert!(
            start_note.contains("Turbopack")
                && start_note.contains("--webpack")
                && start_note.contains("turbopackPluginRuntimeStrategy")
                && start_note.contains("workerThreads"),
            "expected Turbopack containment note on process_start, got: {turbo_start}"
        );

        let turbo_read = super::process_read(
            &core,
            &HarnessRequest {
                id: "turbopack-read".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.read".to_owned(),
                params: json!({ "executionId": turbo_exec_id }),
            },
        )
        .await
        .unwrap();
        let read_note = turbo_read["note"].as_str().unwrap_or_default();
        assert!(
            read_note.contains("Turbopack") && read_note.contains("workerThreads"),
            "expected Turbopack containment note on process_read, got: {turbo_read}"
        );

        // Combined output with both a 127.0.0.11 EPERM and Turbopack failure emits both hints.
        let turbo_pty_id = core
            .harness()
            .run_of(&turbo_exec_id)
            .and_then(|run| run.pty_id)
            .expect("turbopack probe pty_id");
        let combined_hint = loopback_eperm_note_for_output(
            &core,
            &project,
            Some(tainted_agent),
            turbo_pty_id,
            "Error: connect EPERM 127.0.0.11:5433\nPostCssTransformedAsset: node process exited before we could connect to it with exit status: 0",
        )
        .await
        .expect("expected combined hint");
        assert!(
            combined_hint.contains("localhost:5433")
                && combined_hint.contains("sikemux.json")
                && combined_hint.contains("Turbopack")
                && combined_hint.contains("workerThreads"),
            "expected both loopback EPERM and Turbopack hints: {combined_hint}"
        );

        // 2. Unsandboxed run printing the exact same Turbopack panic gets NO containment note.
        let clean_start = process_start(
            &core,
            &HarnessRequest {
                id: "turbopack-clean".to_owned(),
                project: project.clone(),
                agent_id: None,
                method: "process.start".to_owned(),
                params: json!({
                    "label": "unsandboxed-turbopack",
                    "command": "echo 'PostCssTransformedAsset: node process exited before we could connect to it with exit status: 0'; exit 1",
                    "readyWhen": "NEVER_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert!(
            clean_start.get("note").is_none(),
            "unsandboxed run must not emit Turbopack containment note: {clean_start}"
        );

        // 3. A `sikemux.json` task started by a sandboxed agent remains contained under Seatbelt
        //    and MUST NOT gain access to a host loopback port even if `sikemux.json` lists it in
        //    `ports`.
        let host_db = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host_db_port = host_db.local_addr().unwrap().port();
        let db_probe = project_dir.path().join("db_probe.py");
        std::fs::write(
            &db_probe,
            format!(
                "\
import errno, socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.settimeout(2)
try:
    s.connect(('127.0.0.1', {host_db_port}))
    print('UNEXPECTED_CONNECT', flush=True)
    sys.exit(2)
except OSError as e:
    assert e.errno == errno.EPERM, f'expected EPERM, got {{e}}'
    print('Error: connect EPERM 127.0.0.1:{host_db_port}', flush=True)
    sys.exit(1)
"
            ),
        )
        .unwrap();
        std::fs::write(
            project_dir.path().join("sikemux.json"),
            json!({
                "version": 1,
                "ports": { "postgres": host_db_port },
                "tasks": [
                    {
                        "id": "dev",
                        "label": "Dev",
                        "command": "/usr/bin/python3 db_probe.py"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let task_start = process_start(
            &core,
            &HarnessRequest {
                id: "task-start".to_owned(),
                project: project.clone(),
                agent_id: Some(tainted_agent.to_owned()),
                method: "process.start".to_owned(),
                params: json!({
                    "processId": "dev",
                    "readyWhen": "NEVER_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let task_note = task_start["note"].as_str().unwrap_or_default();
        assert!(
            task_note.contains(&format!("localhost:{host_db_port}"))
                && task_note.contains("sikemux.json"),
            "sikemux.json task must remain contained and explain host port block: {task_start}"
        );
        drop(host_db);
    }

    #[cfg(target_os = "macos")]
    fn spawn_external_loopback_echo_server(reply: &str) -> (sikemux_process::command::Child, u16) {
        use sikemux_process::command::Stdio;
        use std::io::{BufRead, BufReader};

        let code = format!(
            "\
import socket, threading
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.bind(('127.0.0.1', 0))
srv.listen(16)
print(srv.getsockname()[1], flush=True)
while True:
    conn, _ = srv.accept()
    try:
        conn.sendall({reply:?}.encode())
    finally:
        conn.close()
"
        );
        let mut child = sikemux_process::user_environment::command("/usr/bin/python3")
            .args(["-c", &code])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn external python loopback server");
        let stdout = child.stdout.take().expect("server stdout");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read server port");
        let port: u16 = line.trim().parse().expect("parse server port");
        (child, port)
    }

    #[cfg(target_os = "macos")]
    struct KillChildOnDrop(sikemux_process::command::Child);

    #[cfg(target_os = "macos")]
    impl Drop for KillChildOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(target_os = "macos")]
    async fn set_project_org_policy(
        core: &Arc<Core>,
        project_dir: &Path,
        org_id: &str,
        policy: crate::server::account::OrgAutonomyPolicyRecord,
    ) {
        use crate::server::workspace::AddProjectParamsExt;
        use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
        use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
        use sikemux_view::workspace::SpaceInfo;
        use std::collections::HashMap;

        let project = match core
            .workspaces()
            .project_by_path_or_id(&project_dir.to_string_lossy())
        {
            Some(existing) => existing,
            None => crate::server::workspace::add_project(
                core,
                AddProjectParams::at(project_dir.to_path_buf()),
            )
            .await
            .unwrap(),
        };
        core.account().stand_in(AccountInfo {
            name: Some("Tester".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: org_id.into(),
                name: org_id.into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        let mut map = HashMap::new();
        map.insert(org_id.to_owned(), policy);
        core.account().set_autonomy_policies(map);
        core.account().set_orgs_policy_reachable(true);
        let space_id = format!("space-{org_id}");
        crate::server::workspace::set_spaces(
            core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: space_id.clone(),
                    name: org_id.into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some(org_id.into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();
        crate::server::workspace::update_project(
            core,
            UpdateProjectParams::space(project.id, Some(space_id)),
        )
        .unwrap();
    }

    /// Regression test for Task #4442 (superseding earlier fix `#4414` / `d293b421dd`, which only
    /// improved EPERM/Turbopack error parsing and diagnostic hints without adding any host-owned
    /// loopback approval or Seatbelt injection, leaving tainted agents unable to reach host Docker
    /// Postgres like `127.0.0.1:5433`).
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn sandboxed_process_start_unblocks_project_trusted_loopback_port_while_preserving_seatbelt_containment(
    ) {
        use crate::server::workspace::AddProjectParamsExt;
        use sikemux_calls::workspace::AddProjectParams;

        let data_dir = tempfile::tempdir().unwrap();
        let data_root = sikemux_process::files::real_path(data_dir.path()).unwrap();
        std::fs::write(data_root.join("vault.json"), "{\"secret\":\"no\"}\n").unwrap();

        // Spawn two external OS child servers (outside `own_ports()`) simulating a host Docker
        // Postgres service (`pg_port`) and an unrelated host service (`other_host_port`).
        let (pg_child, pg_port) = spawn_external_loopback_echo_server("pg-ok");
        let _pg_guard = KillChildOnDrop(pg_child);
        let (other_child, other_host_port) = spawn_external_loopback_echo_server("other-host");
        let _other_guard = KillChildOnDrop(other_child);

        // Seed a saved DB profile matching `pg_port` so we verify DB label annotation in the ask.
        let db_plugin_dir = data_root.join("plugins").join("sikemux.database");
        std::fs::create_dir_all(&db_plugin_dir).unwrap();
        std::fs::write(
            db_plugin_dir.join("profiles.json"),
            json!({
                "profiles": [
                    {
                        "id": "db-studio",
                        "name": "Studio Postgres",
                        "engine": "postgres",
                        "host": "127.0.0.1",
                        "port": pg_port,
                        "database": "studio",
                        "user": "postgres"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let core = Arc::new(Core::new(Default::default(), Some(&data_root)).unwrap());

        // Set up project A as a real git repo with a subdir AND a linked worktree, plus separate project B.
        let proj_a_dir = tempfile::tempdir().unwrap();
        let proj_a = sikemux_process::files::real_path(proj_a_dir.path()).unwrap();
        let proj_a_sub = proj_a.join("apps").join("web");
        std::fs::create_dir_all(&proj_a_sub).unwrap();
        let git_ok = sikemux_process::user_environment::command("git")
            .args(["init", "-q"])
            .current_dir(&proj_a)
            .status()
            .unwrap()
            .success();
        assert!(git_ok, "git init failed");
        let git_commit_ok = sikemux_process::user_environment::command("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ])
            .current_dir(&proj_a)
            .status()
            .unwrap()
            .success();
        assert!(git_commit_ok, "git commit failed");

        let wt_parent = tempfile::tempdir().unwrap();
        let wt_path = sikemux_process::files::real_path(wt_parent.path())
            .unwrap()
            .join("feat-wt");
        let wt_ok = sikemux_process::user_environment::command("git")
            .args([
                "worktree",
                "add",
                "-q",
                "-b",
                "feat-loopback",
                &wt_path.to_string_lossy(),
            ])
            .current_dir(&proj_a)
            .status()
            .unwrap()
            .success();
        assert!(wt_ok, "git worktree add failed");

        let proj_b_dir = tempfile::tempdir().unwrap();
        let proj_b = sikemux_process::files::real_path(proj_b_dir.path()).unwrap();

        let _ = crate::server::workspace::add_project(&core, AddProjectParams::at(proj_a.clone()))
            .await
            .unwrap();
        let _ = crate::server::workspace::add_project(&core, AddProjectParams::at(proj_b.clone()))
            .await
            .unwrap();

        let proj_a_str = proj_a.to_string_lossy().into_owned();
        let wt_str = wt_path.to_string_lossy().into_owned();
        let proj_b_str = proj_b.to_string_lossy().into_owned();

        let agent_a = "agent-trusted-loopback-a";
        let agent_b = "agent-trusted-loopback-b";
        core.space().taint().mark_private(agent_a, "vault:test");
        core.space().taint().mark_private(agent_b, "vault:test");

        // 1. Baseline tainted process_start fails with EPERM against pg_port and emits the
        //    `loopbackPorts: [<pg_port>]` diagnostic hint.
        let baseline_probe = proj_a.join("baseline_pg.py");
        std::fs::write(
            &baseline_probe,
            format!(
                "\
import errno, socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.settimeout(2)
try:
    s.connect(('127.0.0.1', {pg_port}))
    print('UNEXPECTED_PG_CONNECT', flush=True)
    sys.exit(2)
except OSError as e:
    assert e.errno == errno.EPERM, f'expected EPERM, got {{e}}'
    print('Error: connect EPERM 127.0.0.1:{pg_port}', flush=True)
    sys.exit(1)
"
            ),
        )
        .unwrap();

        let baseline = process_start(
            &core,
            &HarnessRequest {
                id: "baseline-pg".into(),
                project: proj_a_str.clone(),
                agent_id: Some(agent_a.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "baseline-pg",
                    "command": "/usr/bin/python3 baseline_pg.py",
                    "readyWhen": "NEVER_READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let baseline_note = baseline["note"].as_str().unwrap_or_default();
        assert!(
            baseline_note.contains(&format!("loopbackPorts: [{pg_port}]")),
            "expected loopbackPorts hint on baseline EPERM, got: {baseline}"
        );

        // 2. Request `loopbackPorts: [pg_port]` -> pauses in AwaitingTrust -> person approves ->
        //    connects to pg_port AND succeeds while other_host_port, 1.1.1.1:80, and
        //    <data_dir>/vault.json STILL fail with EPERM inside Seatbelt.
        let contained_probe = proj_a.join("trusted_pg_probe.py");
        std::fs::write(
            &contained_probe,
            format!(
                "\
import errno, socket
c = socket.create_connection(('127.0.0.1', {pg_port}), timeout=3)
assert c.recv(32) == b'pg-ok', 'expected pg-ok from trusted host port'
c.close()

for label, host, port in [
    ('other_host_port', '127.0.0.1', {other_host_port}),
    ('external_egress', '1.1.1.1', 80),
]:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(2)
    blocked = False
    try:
        s.connect((host, port))
    except OSError as e:
        blocked = (e.errno == errno.EPERM)
    finally:
        s.close()
    assert blocked, f'{{label}} ({{host}}:{{port}}) must still fail with EPERM'

vault_blocked = False
try:
    open({vault:?}).read()
except OSError as e:
    vault_blocked = (e.errno == errno.EPERM)
assert vault_blocked, 'data_dir/vault.json must still fail with EPERM'
print('TRUSTED_PORT_CONTAINED_PASS', flush=True)
",
                vault = data_root.join("vault.json").to_string_lossy(),
            ),
        )
        .unwrap();

        let approved_start = process_start(
            &core,
            &HarnessRequest {
                id: "approve-pg".into(),
                project: proj_a_str.clone(),
                agent_id: Some(agent_a.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "trusted-pg-probe",
                    "command": "/usr/bin/python3 trusted_pg_probe.py && sleep 5",
                    "loopbackPorts": [pg_port],
                    "readyWhen": "TRUSTED_PORT_CONTAINED_PASS",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            approved_start["status"],
            json!("awaiting-trust"),
            "expected awaiting-trust for unapproved loopbackPort: {approved_start}"
        );
        let exec_id = approved_start["executionId"].as_str().unwrap().to_owned();
        let ask = crate::server::tasks::asks(&core)
            .into_iter()
            .find(|ask| ask.execution_id.as_deref() == Some(exec_id.as_str()))
            .expect("expected TrustQuestion for loopbackPorts");
        assert!(
            ask.title.contains(&format!("localhost:{pg_port}")),
            "unexpected TrustQuestion title: {}",
            ask.title
        );
        assert!(
            ask.body.contains("Studio Postgres"),
            "expected saved DB profile label annotation in TrustQuestion body: {}",
            ask.body
        );

        crate::server::tasks::answer_trust(&core, &ask.id, true, None).unwrap();
        let until = Instant::now() + START_BUDGET;
        loop {
            let mut changed = core.harness().changes.subscribe();
            let run = core
                .harness()
                .read(|state| state.run(&proj_a_str, &exec_id))
                .unwrap();
            if run.status != RunStatus::AwaitingTrust || Instant::now() >= until {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), changed.changed()).await;
        }
        let ready = output_appears(
            &core,
            &proj_a_str,
            &exec_id,
            "TRUSTED_PORT_CONTAINED_PASS",
            until,
        )
        .await
        .unwrap();
        if !ready {
            let out = super::process_read(
                &core,
                &HarnessRequest {
                    id: "read-pg".into(),
                    project: proj_a_str.clone(),
                    agent_id: Some(agent_a.into()),
                    method: "process.read".into(),
                    params: json!({ "executionId": exec_id }),
                },
            )
            .await
            .unwrap();
            panic!("trusted_pg_probe failed after approval: {out}");
        }
        let _ = stop_run(&core, &exec_id).await;

        let trust_json: Value = serde_json::from_str(
            &std::fs::read_to_string(data_root.join("task-trust.json")).unwrap(),
        )
        .unwrap();
        let saved_ports = trust_json["loopbackPorts"]
            .as_array()
            .expect("loopbackPorts persisted in task-trust.json");
        assert!(
            saved_ports
                .iter()
                .any(|entry| entry["project"] == proj_a_str && entry["port"] == pg_port),
            "expected ({proj_a_str}, {pg_port}) in task-trust.json: {trust_json}"
        );

        // 3. Second process_start in same project (subdir) AND linked worktree starts with ZERO
        //    prompt and reaches pg_port.
        let quick_pg_code = format!(
            "\
import socket
c = socket.create_connection(('127.0.0.1', {pg_port}), timeout=3)
assert c.recv(32) == b'pg-ok'
c.close()
print('REUSED_PORT_OK', flush=True)
"
        );
        std::fs::write(proj_a_sub.join("sub_pg.py"), &quick_pg_code).unwrap();
        std::fs::write(wt_path.join("wt_pg.py"), &quick_pg_code).unwrap();

        let sub_start = process_start(
            &core,
            &HarnessRequest {
                id: "sub-pg".into(),
                project: proj_a_str.clone(),
                agent_id: Some(agent_a.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "sub-pg",
                    "cwd": "apps/web",
                    "command": "/usr/bin/python3 sub_pg.py && sleep 5",
                    "loopbackPorts": [pg_port],
                    "readyWhen": "REUSED_PORT_OK",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            sub_start["ready"],
            json!(true),
            "subdir run must start with zero prompt and reach pg_port: {sub_start}"
        );
        assert!(crate::server::tasks::asks(&core).is_empty());
        let _ = stop_run(&core, sub_start["executionId"].as_str().unwrap()).await;

        let wt_start = process_start(
            &core,
            &HarnessRequest {
                id: "wt-pg".into(),
                project: wt_str.clone(),
                agent_id: Some(agent_a.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "wt-pg",
                    "command": "/usr/bin/python3 wt_pg.py && sleep 5",
                    "loopbackPorts": [pg_port],
                    "readyWhen": "REUSED_PORT_OK",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            wt_start["ready"],
            json!(true),
            "worktree run must start with zero prompt and reach pg_port: {wt_start}"
        );
        assert!(crate::server::tasks::asks(&core).is_empty());
        let _ = stop_run(&core, wt_start["executionId"].as_str().unwrap()).await;

        // 4. Tainted agent in a DIFFERENT project still gets EPERM on pg_port.
        std::fs::write(
            proj_b.join("isolated_pg.py"),
            format!(
                "\
import errno, socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.settimeout(2)
try:
    s.connect(('127.0.0.1', {pg_port}))
    print('LEAKED_CROSS_PROJECT', flush=True)
    sys.exit(2)
except OSError as e:
    assert e.errno == errno.EPERM, f'expected EPERM in other project, got {{e}}'
    print('OTHER_PROJECT_BLOCKED', flush=True)
"
            ),
        )
        .unwrap();
        let proj_b_start = process_start(
            &core,
            &HarnessRequest {
                id: "proj-b-pg".into(),
                project: proj_b_str.clone(),
                agent_id: Some(agent_b.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "proj-b-pg",
                    "command": "/usr/bin/python3 isolated_pg.py && sleep 5",
                    "readyWhen": "OTHER_PROJECT_BLOCKED",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            proj_b_start["ready"],
            json!(true),
            "other project must stay isolated and get EPERM on pg_port: {proj_b_start}"
        );
        let _ = stop_run(&core, proj_b_start["executionId"].as_str().unwrap()).await;

        // 5. Immediate rejections with ZERO trust asks created: own_ports(), port 53,
        //    >8 ports, loopbackPorts + uncontained, ExternalChatTaint, Offline, ReadOnly,
        //    plus fail-closed own_ports() == None.
        assert!(
            crate::server::tasks::validate_loopback_ports_with_own_ports(&[pg_port], None).is_err(),
            "missing own_ports() must fail closed"
        );
        let core_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let own_port = core_listener.local_addr().unwrap().port();
        for (case, params) in [
            (
                "own_ports",
                json!({ "command": "echo hi", "loopbackPorts": [own_port] }),
            ),
            (
                "port_53",
                json!({ "command": "echo hi", "loopbackPorts": [53] }),
            ),
            (
                "port_0",
                json!({ "command": "echo hi", "loopbackPorts": [0] }),
            ),
            (
                "too_many_ports",
                json!({ "command": "echo hi", "loopbackPorts": [5001, 5002, 5003, 5004, 5005, 5006, 5007, 5008, 5009] }),
            ),
            (
                "mutually_exclusive",
                json!({ "command": "echo hi", "loopbackPorts": [pg_port], "uncontained": true }),
            ),
            (
                "server_own_listen_port",
                json!({
                    "command": "pnpm --filter @games/blackwind exec vite preview --port 4186 --strictPort --host 127.0.0.1",
                    "loopbackPorts": [4186],
                }),
            ),
        ] {
            let err = process_start(
                &core,
                &HarnessRequest {
                    id: format!("reject-{case}"),
                    project: proj_a_str.clone(),
                    agent_id: Some(agent_a.into()),
                    method: "process.start".into(),
                    params,
                },
                false,
            )
            .await
            .expect_err(&format!("{case} must be rejected immediately"));
            assert!(!err.is_empty(), "{case} error should explain rejection");
            assert!(
                crate::server::tasks::asks(&core).is_empty(),
                "{case} must create zero trust asks"
            );
        }
        drop(core_listener);

        let ext_agent = "agent-loopback-external-chat";
        core.space().taint().mark_external_chat(
            ext_agent,
            crate::server::space::taint::ExternalChatTaint {
                scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
                org_id: "org-test".into(),
                project_scope: proj_a_str.clone(),
                bound_folder: proj_a_str.clone(),
                thread_id: "thread-lb".into(),
                peer_member: "peer@example".into(),
                marked_at: 1,
                permanent: true,
                trust_level: None,
            },
        );
        assert!(
            process_start(
                &core,
                &HarnessRequest {
                    id: "reject-ext".into(),
                    project: proj_a_str.clone(),
                    agent_id: Some(ext_agent.into()),
                    method: "process.start".into(),
                    params: json!({ "command": "echo hi", "loopbackPorts": [pg_port] }),
                },
                false,
            )
            .await
            .is_err(),
            "ExternalChatTaint must reject loopbackPorts immediately"
        );
        assert!(crate::server::tasks::asks(&core).is_empty());

        for (label, policy) in [
            (
                "offline",
                crate::server::account::OrgAutonomyPolicyRecord {
                    org_id: "org-lb".into(),
                    org_name: "Org".into(),
                    egress_mode: Some("offline".into()),
                    ..Default::default()
                },
            ),
            (
                "read_only",
                crate::server::account::OrgAutonomyPolicyRecord {
                    org_id: "org-lb".into(),
                    org_name: "Org".into(),
                    max_autonomous_shell_risk: Some("read_only".into()),
                    ..Default::default()
                },
            ),
        ] {
            set_project_org_policy(&core, &proj_b, "org-lb", policy).await;
            assert!(
                process_start(
                    &core,
                    &HarnessRequest {
                        id: format!("reject-org-{label}"),
                        project: proj_b_str.clone(),
                        agent_id: Some(agent_b.into()),
                        method: "process.start".into(),
                        params: json!({ "command": "echo hi", "loopbackPorts": [pg_port] }),
                    },
                    false,
                )
                .await
                .is_err(),
                "org policy {label} must reject loopbackPorts immediately"
            );
            assert!(
                crate::server::tasks::asks(&core).is_empty(),
                "org policy {label} must create zero trust asks"
            );
        }
    }

    /// Regression test for Task #4442 (superseding earlier fix `#4414` / `d293b421dd`, which only
    /// detected Turbopack child-worker ephemeral loopback IPC failures without offering a one-tap
    /// single-use uncontained escape hatch).
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn sandboxed_process_start_uncontained_once_unblocks_ephemeral_turbopack_ipc_without_persisting(
    ) {
        use crate::server::workspace::AddProjectParamsExt;
        use sikemux_calls::workspace::AddProjectParams;

        let data_dir = tempfile::tempdir().unwrap();
        let data_root = sikemux_process::files::real_path(data_dir.path()).unwrap();
        let core = Arc::new(Core::new(Default::default(), Some(&data_root)).unwrap());

        let proj_dir = tempfile::tempdir().unwrap();
        let proj = sikemux_process::files::real_path(proj_dir.path()).unwrap();
        let _ = crate::server::workspace::add_project(&core, AddProjectParams::at(proj.clone()))
            .await
            .unwrap();
        let proj_str = proj.to_string_lossy().into_owned();

        let agent_id = "agent-turbopack-uncontained-once";
        core.space().taint().mark_private(agent_id, "vault:test");

        // Parent binds 127.0.0.1:0 and spawns a child worker that connects back, mirroring
        // Next.js 16 Turbopack's PostCSS worker pool.
        std::fs::write(
            proj.join("turbopack_ephemeral_ipc.py"),
            "\
import errno, socket, subprocess, sys, threading
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.bind(('127.0.0.1', 0))
srv.listen(1)
port = srv.getsockname()[1]
def accept_one():
    try:
        conn, _ = srv.accept()
        conn.sendall(b'ipc-ok')
        conn.close()
    except OSError:
        pass
srv.settimeout(3)
t = threading.Thread(target=accept_one, daemon=True)
t.start()
child_code = f'''
import errno, socket, sys
c = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
c.settimeout(2)
try:
    c.connect(('127.0.0.1', {port}))
    assert c.recv(16) == b'ipc-ok'
    sys.exit(0)
except OSError as e:
    sys.exit(42 if e.errno == errno.EPERM else 3)
'''
proc = subprocess.run([sys.executable, '-c', child_code], check=False)
srv.close()
if proc.returncode == 0:
    print('READY', flush=True)
    sys.exit(0)
assert proc.returncode == 42, f'expected child EPERM (42), got {{proc.returncode}}'
print('Error: PostCssTransformedAsset: node process exited before we could connect to it with exit status: 0', flush=True)
sys.exit(1)
",
        )
        .unwrap();

        // 1. Baseline tainted run fails with EPERM and suggests --webpack and `uncontained: true`.
        let baseline = process_start(
            &core,
            &HarnessRequest {
                id: "turbo-baseline".into(),
                project: proj_str.clone(),
                agent_id: Some(agent_id.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "turbo-probe",
                    "command": "/usr/bin/python3 turbopack_ephemeral_ipc.py",
                    "readyWhen": "READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(baseline["ready"], json!(false));
        let baseline_note = baseline["note"].as_str().unwrap_or_default();
        assert!(
            baseline_note.contains("--webpack") && baseline_note.contains("uncontained: true"),
            "expected --webpack and uncontained: true hint, got: {baseline}"
        );

        // 2. Request `uncontained: true` -> pauses in AwaitingTrust -> approve -> prints READY.
        let uncontained_start = process_start(
            &core,
            &HarnessRequest {
                id: "turbo-uncontained".into(),
                project: proj_str.clone(),
                agent_id: Some(agent_id.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "turbo-probe",
                    "command": "/usr/bin/python3 turbopack_ephemeral_ipc.py && sleep 5",
                    "uncontained": true,
                    "readyWhen": "READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            uncontained_start["status"],
            json!("awaiting-trust"),
            "expected awaiting-trust for uncontained: true: {uncontained_start}"
        );
        let exec_id = uncontained_start["executionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let task_id = uncontained_start["processId"].as_str().unwrap().to_owned();
        let ask = crate::server::tasks::asks(&core)
            .into_iter()
            .find(|ask| ask.execution_id.as_deref() == Some(exec_id.as_str()))
            .expect("expected TrustQuestion for uncontained: true");
        assert_eq!(ask.confirm_label, "Run uncontained once");
        assert!(
            ask.body.contains("Runs outside the sandbox with your full local network and filesystem access (one-time approval, never saved)."),
            "unexpected risk copy: {}",
            ask.body
        );
        assert!(
            ask.commands
                .iter()
                .any(|c| c.command.contains("turbopack_ephemeral_ipc.py")),
            "TrustQuestion must name exact command: {:?}",
            ask.commands
        );
        assert!(
            ask.commands.iter().any(|c| c.command == proj_str),
            "TrustQuestion must name exact cwd: {:?}",
            ask.commands
        );

        crate::server::tasks::answer_trust(&core, &ask.id, true, None).unwrap();
        let until = Instant::now() + START_BUDGET;
        loop {
            let mut changed = core.harness().changes.subscribe();
            let run = core
                .harness()
                .read(|state| state.run(&proj_str, &exec_id))
                .unwrap();
            if run.status != RunStatus::AwaitingTrust || Instant::now() >= until {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), changed.changed()).await;
        }
        let ready = output_appears(&core, &proj_str, &exec_id, "READY", until)
            .await
            .unwrap();
        assert!(ready, "uncontained run must print READY");
        assert_eq!(
            core.harness().run_of(&exec_id).and_then(|run| run.agent_id),
            Some(agent_id.to_owned()),
            "uncontained run must keep agent_id ownership"
        );
        let _ = stop_run(&core, &exec_id).await;

        // 3. task-trust.json has NO persisted uncontained grant; subsequent process_start (without
        //    uncontained: true) AND process_restart run sandboxed again (EPERM).
        let trust_path = data_root.join("task-trust.json");
        if trust_path.exists() {
            let contents = std::fs::read_to_string(&trust_path).unwrap();
            assert!(
                !contents.contains("uncontained"),
                "task-trust.json must never persist uncontained grants: {contents}"
            );
        }

        let next_start = process_start(
            &core,
            &HarnessRequest {
                id: "turbo-next-sandboxed".into(),
                project: proj_str.clone(),
                agent_id: Some(agent_id.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "turbo-probe-next",
                    "command": "/usr/bin/python3 turbopack_ephemeral_ipc.py",
                    "readyWhen": "READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            next_start["ready"],
            json!(false),
            "subsequent process_start without uncontained must run sandboxed again: {next_start}"
        );
        assert!(
            next_start["note"]
                .as_str()
                .unwrap_or_default()
                .contains("Turbopack"),
            "subsequent process_start must hit Seatbelt again: {next_start}"
        );

        let restart_answer = process_start(
            &core,
            &HarnessRequest {
                id: "turbo-restart".into(),
                project: proj_str.clone(),
                agent_id: Some(agent_id.into()),
                method: "process.restart".into(),
                params: json!({ "processId": task_id }),
            },
            true,
        )
        .await
        .unwrap();
        let restart_exec_id = restart_answer["executionId"].as_str().unwrap().to_owned();
        let restart_until = Instant::now() + Duration::from_secs(10);
        loop {
            let run = core
                .harness()
                .read(|state| state.run(&proj_str, &restart_exec_id))
                .unwrap();
            if !run.status.is_active() || Instant::now() >= restart_until {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let restart_read = super::process_read(
            &core,
            &HarnessRequest {
                id: "turbo-restart-read".into(),
                project: proj_str.clone(),
                agent_id: Some(agent_id.into()),
                method: "process.read".into(),
                params: json!({ "executionId": restart_exec_id }),
            },
        )
        .await
        .unwrap();
        assert!(
            !restart_read["output"]
                .as_str()
                .unwrap_or_default()
                .contains("READY"),
            "process_restart must NOT inherit uncontained: {restart_read}"
        );
        assert!(
            restart_read["note"]
                .as_str()
                .unwrap_or_default()
                .contains("Turbopack"),
            "process_restart must run sandboxed again and emit Turbopack note: {restart_read}"
        );

        // 4. Untainted agent in a standard org treats `uncontained: true` as a no-op (zero prompt).
        let clean_start = process_start(
            &core,
            &HarnessRequest {
                id: "turbo-clean-noop".into(),
                project: proj_str.clone(),
                agent_id: Some("agent-untainted-noop".into()),
                method: "process.start".into(),
                params: json!({
                    "label": "clean-noop",
                    "command": "/usr/bin/python3 turbopack_ephemeral_ipc.py && sleep 5",
                    "uncontained": true,
                    "readyWhen": "READY",
                }),
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            clean_start["ready"],
            json!(true),
            "untainted agent uncontained: true must be a no-op without prompting: {clean_start}"
        );
        assert!(crate::server::tasks::asks(&core).is_empty());
        let _ = stop_run(&core, clean_start["executionId"].as_str().unwrap()).await;

        // 5. ExternalChatTaint, Offline, ReadOnly, and enforce_fail_closed all reject
        //    `uncontained: true` immediately with ZERO trust asks created.
        let ext_agent = "agent-uncontained-external-chat";
        core.space().taint().mark_external_chat(
            ext_agent,
            crate::server::space::taint::ExternalChatTaint {
                scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
                org_id: "org-test".into(),
                project_scope: proj_str.clone(),
                bound_folder: proj_str.clone(),
                thread_id: "thread-uc".into(),
                peer_member: "peer@example".into(),
                marked_at: 1,
                permanent: true,
                trust_level: None,
            },
        );
        assert!(
            process_start(
                &core,
                &HarnessRequest {
                    id: "reject-uc-ext".into(),
                    project: proj_str.clone(),
                    agent_id: Some(ext_agent.into()),
                    method: "process.start".into(),
                    params: json!({ "command": "echo hi", "uncontained": true }),
                },
                false,
            )
            .await
            .is_err(),
            "ExternalChatTaint must reject uncontained: true immediately"
        );
        assert!(crate::server::tasks::asks(&core).is_empty());

        for (label, policy) in [
            (
                "offline",
                crate::server::account::OrgAutonomyPolicyRecord {
                    org_id: "org-uc".into(),
                    org_name: "Org".into(),
                    egress_mode: Some("offline".into()),
                    ..Default::default()
                },
            ),
            (
                "read_only",
                crate::server::account::OrgAutonomyPolicyRecord {
                    org_id: "org-uc".into(),
                    org_name: "Org".into(),
                    max_autonomous_shell_risk: Some("read_only".into()),
                    ..Default::default()
                },
            ),
            (
                "enforce_fail_closed",
                crate::server::account::OrgAutonomyPolicyRecord {
                    org_id: "org-uc".into(),
                    org_name: "Org".into(),
                    enforce_fail_closed: true,
                    ..Default::default()
                },
            ),
        ] {
            set_project_org_policy(&core, &proj, "org-uc", policy).await;
            assert!(
                process_start(
                    &core,
                    &HarnessRequest {
                        id: format!("reject-uc-{label}"),
                        project: proj_str.clone(),
                        agent_id: Some(agent_id.into()),
                        method: "process.start".into(),
                        params: json!({ "command": "echo hi", "uncontained": true }),
                    },
                    false,
                )
                .await
                .is_err(),
                "org policy {label} must reject uncontained: true immediately"
            );
            assert!(
                crate::server::tasks::asks(&core).is_empty(),
                "org policy {label} must create zero trust asks"
            );
        }
    }

    /// Regression test for Task #4494: verifies a sandboxed `process_start` can allocate its own
    /// kernel-scoped PTY (unblocking `scripts/shots.mjs` / `examples/film`) and bind+self-connect
    /// on `SIKEMUX_SANDBOX_LOOPBACK_PORTS` (unblocking `loopback_relay` tests even on non-worktree
    /// `main` checkouts), while keeping external `/dev/ttys*`, ephemeral `127.0.0.1:0`, host
    /// loopback services, external egress, and `ExternalChatTaint` strictly `EPERM`-blocked.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread")]
    async fn sandboxed_process_start_allows_scoped_pty_and_self_loopback_ports_while_preserving_isolation(
    ) {
        use sikemux_process::command::Stdio;
        use std::io::{BufRead, BufReader};

        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let project_dir = tempfile::tempdir().unwrap();
        let project = sikemux_process::files::real_path(project_dir.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Hold an external PTY and an external loopback server outside the sandbox.
        let mut ext_pty_holder = sikemux_process::user_environment::command("/usr/bin/python3")
            .args([
                "-c",
                "import os, pty, sys; m, s = pty.openpty(); print(os.ttyname(s), flush=True); sys.stdin.read()",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn external PTY holder");
        let mut ext_pty_line = String::new();
        BufReader::new(ext_pty_holder.stdout.take().unwrap())
            .read_line(&mut ext_pty_line)
            .expect("read external tty");
        let external_tty = ext_pty_line.trim().to_owned();
        assert!(external_tty.starts_with("/dev/ttys"));

        let (host_child, host_port) = spawn_external_loopback_echo_server("host-secret");
        let _host_guard = KillChildOnDrop(host_child);

        let tainted_agent = "agent-sandbox-pty-self-loopback";
        core.space()
            .taint()
            .mark_private(tainted_agent, "vault:test");

        let probe_path = project_dir.path().join("pty_and_self_loopback.py");
        std::fs::write(
            &probe_path,
            format!(
                "\
import errno, fcntl, os, pty, socket, subprocess, sys, termios, threading

# 0. Inherited stdio PTY fd must keep working for ttyname/tcgetattr/TIOCGWINSZ.
assert os.isatty(0), 'expected inherited PTY on stdin'
assert os.ttyname(0).startswith('/dev/ttys'), f'unexpected stdin ttyname: {{os.ttyname(0)!r}}'
termios.tcgetattr(0)
fcntl.ioctl(0, termios.TIOCGWINSZ, b'\\x00' * 8)

# 1. Own PTY allocation + slave child I/O must succeed; external host PTY must fail with EPERM
#    for BOTH O_RDONLY and O_RDWR.
master, slave = pty.openpty()
slave_name = os.ttyname(slave)
child = subprocess.Popen(
    [sys.executable, '-c', 'import os; fd = os.open(' + repr(slave_name) + ', os.O_RDWR); os.write(fd, b\"own-pty-ok\\\\n\"); os.close(fd)'],
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.PIPE,
)
pty_bytes = os.read(master, 64)
_, child_err = child.communicate(timeout=5)
rd_fd = os.open(slave_name, os.O_RDONLY | os.O_NOCTTY)
os.close(rd_fd)
os.close(master)
os.close(slave)
assert child.returncode == 0, f'own PTY child failed: {{child_err}}'
assert b'own-pty-ok' in pty_bytes, f'unexpected PTY bytes: {{pty_bytes!r}}'

for label, flags in [
    ('O_RDONLY', os.O_RDONLY | os.O_NOCTTY),
    ('O_RDWR', os.O_RDWR | os.O_NOCTTY),
]:
    ext_pty_blocked = False
    detail = None
    try:
        fd = os.open({external_tty:?}, flags)
        os.close(fd)
    except OSError as e:
        detail = repr(e)
        ext_pty_blocked = (e.errno == errno.EPERM)
    assert ext_pty_blocked, f'external /dev/ttys ({{label}}) must remain EPERM-blocked, got {{detail}}'

# 2. Self-bind + self-connect using SIKEMUX_SANDBOX_LOOPBACK_PORTS must succeed.
raw_ports = os.environ.get('SIKEMUX_SANDBOX_LOOPBACK_PORTS', '')
ports = [int(p) for p in raw_ports.split(',') if p.strip().isdigit()]
assert len(ports) >= 1, f'expected SIKEMUX_SANDBOX_LOOPBACK_PORTS, got {{raw_ports!r}}'
assert all(31000 <= p <= 39999 for p in ports), f'expected 31k pool ports on main, got {{ports}}'

srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.bind(('127.0.0.1', ports[0]))
srv.listen(1)
def accept_one():
    conn, _ = srv.accept()
    assert conn.recv(16) == b'ping'
    conn.sendall(b'pong')
    conn.close()
t = threading.Thread(target=accept_one, daemon=True)
t.start()
cli = socket.create_connection(('127.0.0.1', ports[0]), timeout=3)
cli.sendall(b'ping')
assert cli.recv(16) == b'pong'
cli.close()
t.join(timeout=3)
srv.close()

# 3. Ephemeral 127.0.0.1:0 self-connect, external host server, and external egress stay EPERM.
eph = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
eph.bind(('127.0.0.1', 0))
eph.listen(1)
eph_port = eph.getsockname()[1]
for label, host, port in [
    ('ephemeral', '127.0.0.1', eph_port),
    ('host_server', '127.0.0.1', {host_port}),
    ('external_egress', '1.1.1.1', 80),
]:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(2)
    blocked = False
    try:
        s.connect((host, port))
    except OSError as e:
        blocked = (e.errno == errno.EPERM)
    finally:
        s.close()
    assert blocked, f'{{label}} ({{host}}:{{port}}) must remain EPERM-blocked'
eph.close()

print('PTY_AND_SELF_LOOPBACK_PASS', flush=True)
"
            ),
        )
        .unwrap();

        let start = process_start(
            &core,
            &HarnessRequest {
                id: "pty-self-loopback".into(),
                project: project.clone(),
                agent_id: Some(tainted_agent.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "pty-self-loopback",
                    "command": "/usr/bin/python3 pty_and_self_loopback.py && sleep 5",
                    "readyWhen": "PTY_AND_SELF_LOOPBACK_PASS",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let exec_id = start["executionId"].as_str().unwrap().to_owned();
        if start["ready"] != json!(true) {
            let out = super::process_read(
                &core,
                &HarnessRequest {
                    id: "pty-self-loopback-read".into(),
                    project: project.clone(),
                    agent_id: Some(tainted_agent.into()),
                    method: "process.read".into(),
                    params: json!({ "executionId": exec_id }),
                },
            )
            .await
            .unwrap();
            panic!("pty_and_self_loopback probe failed: start={start} read={out}");
        }
        let _ = stop_run(&core, &exec_id).await;

        // 4. ExternalChatTaint must never receive SIKEMUX_SANDBOX_LOOPBACK_PORTS, must not be
        //    allowed to allocate PTYs, and must still get EPERM on external `/dev/ttys*` reads/writes.
        let ext_agent = "agent-sandbox-ext-no-self-ports";
        core.space().taint().mark_external_chat(
            ext_agent,
            crate::server::space::taint::ExternalChatTaint {
                scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
                org_id: "org-test".into(),
                project_scope: project.clone(),
                bound_folder: project.clone(),
                thread_id: "thread-pty".into(),
                peer_member: "peer@example".into(),
                marked_at: 1,
                permanent: true,
                trust_level: None,
            },
        );
        let ext_probe = project_dir.path().join("ext_no_self_ports.py");
        std::fs::write(
            &ext_probe,
            format!(
                "\
import errno, os
assert 'SIKEMUX_SANDBOX_LOOPBACK_PORTS' not in os.environ, f'ExternalChatTaint leaked env: {{os.environ.get(\"SIKEMUX_SANDBOX_LOOPBACK_PORTS\")!r}}'
for op_label, fn in [
    ('os.openpty', lambda: os.openpty()),
    ('open(/dev/ptmx)', lambda: os.open('/dev/ptmx', os.O_RDWR)),
]:
    pty_blocked = False
    detail = None
    try:
        res = fn()
        if isinstance(res, tuple):
            os.close(res[0])
            os.close(res[1])
        else:
            os.close(res)
    except OSError as e:
        detail = repr(e)
        pty_blocked = (e.errno == errno.EPERM)
    assert pty_blocked, f'ExternalChatTaint {{op_label}} must fail with EPERM, got {{detail}}'
for label, flags in [
    ('O_RDONLY', os.O_RDONLY | os.O_NOCTTY),
    ('O_RDWR', os.O_RDWR | os.O_NOCTTY),
]:
    blocked = False
    try:
        fd = os.open({external_tty:?}, flags)
        os.close(fd)
    except OSError as e:
        blocked = (e.errno == errno.EPERM)
    assert blocked, f'ExternalChatTaint external /dev/ttys ({{label}}) must fail with EPERM'
print('EXT_NO_SELF_PORTS_OK', flush=True)
"
            ),
        )
        .unwrap();
        let ext_start = process_start(
            &core,
            &HarnessRequest {
                id: "ext-no-self-ports".into(),
                project: project.clone(),
                agent_id: Some(ext_agent.into()),
                method: "process.start".into(),
                params: json!({
                    "label": "ext-no-self-ports",
                    "command": "/usr/bin/python3 ext_no_self_ports.py && sleep 5",
                    "readyWhen": "EXT_NO_SELF_PORTS_OK",
                }),
            },
            false,
        )
        .await
        .unwrap();
        let ext_exec_id = ext_start["executionId"].as_str().unwrap().to_owned();
        if ext_start["status"] == json!("awaiting-trust") {
            let ask = crate::server::tasks::asks(&core)
                .into_iter()
                .find(|ask| ask.execution_id.as_deref() == Some(ext_exec_id.as_str()))
                .expect("expected pending trust ask for ExternalChatTaint run");
            crate::server::tasks::answer_trust(&core, &ask.id, true, None).unwrap();
            let until = Instant::now() + START_BUDGET;
            loop {
                let mut changed = core.harness().changes.subscribe();
                let run = core
                    .harness()
                    .read(|state| state.run(&project, &ext_exec_id))
                    .unwrap();
                if run.status != RunStatus::AwaitingTrust || Instant::now() >= until {
                    break;
                }
                let _ = tokio::time::timeout(Duration::from_millis(200), changed.changed()).await;
            }
            let ready =
                output_appears(&core, &project, &ext_exec_id, "EXT_NO_SELF_PORTS_OK", until)
                    .await
                    .unwrap();
            assert!(ready, "expected EXT_NO_SELF_PORTS_OK");
        } else {
            assert_eq!(ext_start["ready"], json!(true), "ext_start: {ext_start}");
        }
        let _ = stop_run(&core, &ext_exec_id).await;

        drop(ext_pty_holder.stdin.take());
        let _ = ext_pty_holder.wait();
    }
}
