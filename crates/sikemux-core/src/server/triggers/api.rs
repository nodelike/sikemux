use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_calls::triggers::{AddTriggerParams, HoldTriggerParams, TriggerOn, TriggerWakes};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::TriggerWhen;
use sikemux_view::playbook::RunsAlone;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::tasks::command_allowed;
use crate::server::workspace_state::WorkspaceParts;

use super::super::board::goal::learned;
use super::super::chat::reset::when;
use super::super::Core;
use super::dispatch::{next_after, next_daily, show};
use super::{
    check, ci, cloud, mail, on_mod, park, push_reminders, rundeck, webhook_filter, FiringGuard,
    Trigger, MAX_AHEAD_SECONDS, MAX_PER_AGENT, MAX_PER_BOARD, MAX_PROMPT_CHARS, MAX_TITLE_CHARS,
    MAX_TRIGGERS, MIN_EVERY_SECONDS, WEEKDAYS,
};

const TIMES: [&str; 4] = ["in", "at", "every", "daily"];

pub(crate) async fn add(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = crate::server::caller::agent_of(request, "wait_schedule")?;
    let params = &request.params;
    let title = text(params, "title", MAX_TITLE_CHARS)?;
    let prompt = text(params, "prompt", MAX_PROMPT_CHARS)?;
    let board = match params.get("board") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(crate::server::caller::project_of(core, request)),
        Some(_) => return Err("board must be a boolean".into()),
    };
    let work_id = match super::super::delivery_contract::parse_work_id(params)? {
        Some(work) => Some(
            work.board_id()
                .and_then(|id| u64::try_from(id).ok())
                .ok_or("work_id must refer to a work item id")?,
        ),
        None => match params.get("work").or_else(|| params.get("task")) {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .filter(|id| *id >= 1)
                    .ok_or("work_id must be a work item id")?,
            ),
        },
    };
    if board.is_some() && work_id.is_some() {
        return Err("Give either board or work, not both".into());
    }
    let work_project = match work_id {
        Some(id) => {
            let project = crate::server::caller::project_of(core, request);
            super::super::board::standing_trigger_target(core, &project, id)?;
            Some(project)
        }
        None => None,
    };
    let project_scoped = work_project.clone().or_else(|| board.clone());
    let now = epoch_ms();
    let ci = match params.get("ci") {
        None | Some(Value::Null) => None,
        Some(Value::String(on)) if !on.trim().is_empty() => {
            if project_scoped.is_some()
                || given(params, "webhook")
                || TIMES.iter().any(|key| given(params, key))
            {
                return Err("A CI trigger prompts this chat once CI ends, so give it no time, webhook, board or work".into());
            }
            let (mut watch, shown) = ci::watch(core, &request.project, on.trim()).await?;
            match ci::ended(core, &watch, true).await? {
                ci::Ci::Ended(said, _) => {
                    return Ok(
                        json!({ "ended": said, "note": "It already ended, so no trigger was set." }),
                    );
                }
                ci::Ci::Going { running: true } => watch.mark_running(now),
                ci::Ci::Going { running: false } => {}
            }
            Some((watch, shown))
        }
        Some(_) => return Err("ci must be a commit, a branch or a CI run's address or id".into()),
    };
    let park = match park::asked(params) {
        false => None,
        true => {
            if ci.is_some()
                || project_scoped.is_some()
                || given(params, "webhook")
                || given(params, "check")
                || TIMES.iter().any(|key| given(params, key))
            {
                return Err("A process or agent trigger prompts this chat once what it waits on happens, so give it only until and timeout, no time, ci, check, webhook, board or work".into());
            }
            let timeout = park::timeout(params)?;
            match park::set(core, request).await? {
                park::Parked::Already(said) => {
                    return Ok(
                        json!({ "happened": said, "note": "It already happened, so no trigger was set." }),
                    )
                }
                park::Parked::Waits(park, shown) => Some((park, shown, now + timeout * 1000)),
            }
        }
    };
    let rundeck = match params.get("rundeck") {
        None | Some(Value::Null) => None,
        Some(on) => {
            if ci.is_some()
                || park.is_some()
                || project_scoped.is_some()
                || given(params, "webhook")
                || given(params, "check")
                || TIMES.iter().any(|key| given(params, key))
            {
                return Err("A Rundeck trigger prompts this chat once its run ends, so give it only timeout, no time, ci, process, agent, check, webhook, board or work".into());
            }
            let gives_up_at = now + park::timeout(params)? * 1000;
            match rundeck::asked(core, on, now, gives_up_at).await? {
                rundeck::Asked::Ended(said) => {
                    return Ok(
                        json!({ "ended": said, "note": "It already ended, so no trigger was set." }),
                    )
                }
                rundeck::Asked::Waits(run, shown) => Some((run, shown)),
            }
        }
    };
    let check = match params.get("check") {
        None | Some(Value::Null) => None,
        Some(Value::String(command)) if !command.trim().is_empty() => {
            if !given(params, "every") && !given(params, "daily") {
                return Err("A check runs each time a repeating trigger comes due, so give it every or daily".into());
            }
            let dir = project_scoped
                .clone()
                .unwrap_or_else(|| request.project.clone());
            let command = command.trim();
            if !command_allowed(core, &agent_id, &request.project, &dir, command).await {
                return Err("The person did not approve the check's command".into());
            }
            let mut check = check::Check::first(command.to_owned(), dir).await?;
            check.dir = super::repo_path::encode_for_core(core, &check.dir);
            Some(check)
        }
        Some(_) => return Err("check must be a shell command".into()),
    };
    let watch = match params.get("mod") {
        None | Some(Value::Null) => None,
        Some(Value::String(on)) => {
            if ci.is_some()
                || park.is_some()
                || given(params, "webhook")
                || given(params, "check")
                || TIMES.iter().any(|key| given(params, key))
            {
                return Err("A mod trigger fires when a document in its collection is added or changed, so give it no time, ci, process, agent, check or webhook".into());
            }
            Some(on_mod::Watch::asked(core, on.trim(), params.get("where"))?)
        }
        Some(_) => {
            return Err(
                "mod must be a mod's id and one of its collections, such as posts/drafts".into(),
            )
        }
    };
    let is_webhook = matches!(params.get("webhook"), Some(Value::Bool(true)));
    if watch.is_none() && !is_webhook && given(params, "where") {
        return Err("where goes with mod or webhook".into());
    }
    let mail_watch = match params.get("mail") {
        None | Some(Value::Null) => None,
        Some(spec_val) => {
            if ci.is_some()
                || park.is_some()
                || rundeck.is_some()
                || watch.is_some()
                || given(params, "webhook")
                || given(params, "check")
                || TIMES.iter().any(|key| given(params, key))
            {
                return Err("A mail trigger fires when a matching email arrives, so give it no time, ci, process, agent, rundeck, mod, check or webhook".into());
            }
            Some(mail::MailWatch::from_params(core, spec_val)?)
        }
    };
    let webhook_filter = match (is_webhook, params.get("where")) {
        (true, Some(value)) if !value.is_null() => webhook_filter::WebhookFilter::parse(value)?,
        _ => None,
    };
    let (rule, next_at, hook_id) = match params.get("webhook") {
        _ if mail_watch.is_some() => {
            let (account, summary) = mail_watch
                .as_ref()
                .map(|m| (m.account_alias.clone(), m.summary()))
                .unwrap_or_default();
            (TriggerWhen::Mail { account, summary }, None, None)
        }
        _ if watch.is_some() => {
            let on = watch.as_ref().map(on_mod::Watch::on).unwrap_or_default();
            (TriggerWhen::Mod { on }, None, None)
        }
        _ if park.is_some() => {
            let at = park.as_ref().map_or(now, |(_, _, at)| *at);
            (TriggerWhen::Once { at }, Some(at), None)
        }
        _ if rundeck.is_some() => {
            let at = rundeck.as_ref().map_or(now, |(run, _)| run.gives_up_at);
            (
                TriggerWhen::Once { at },
                Some(now + rundeck::LOOK_AGAIN_MS),
                None,
            )
        }
        _ if ci.is_some() => {
            let (look_again, shown) = (ci.as_ref())
                .map(|(watch, shown)| (watch.look_again_ms(), shown.clone()))
                .unwrap_or_default();
            (TriggerWhen::Ci { on: shown }, Some(now + look_again), None)
        }
        Some(Value::Bool(true)) => {
            if TIMES.iter().any(|key| given(params, key)) {
                return Err("A webhook trigger fires on each request, so give it no time".into());
            }
            let hook = super::super::hooks::register_hook(core)
                .await
                .map_err(|error| format!("the webhook could not be made: {error}"))?;
            (
                TriggerWhen::Webhook { url: hook.url },
                None,
                Some(hook.hook_id),
            )
        }
        None | Some(Value::Null) | Some(Value::Bool(false)) => {
            let (rule, next_at) = when_of(params, now)?;
            (rule, Some(next_at), None)
        }
        Some(_) => return Err("webhook must be a boolean".into()),
    };
    let added = core.triggers().change(|state| {
        let (own, most, whose) = match project_scoped.as_deref() {
            Some(project) => (
                state
                    .triggers
                    .iter()
                    .filter(|trigger| trigger.project_folder() == Some(project))
                    .count(),
                MAX_PER_BOARD,
                "This project's board",
            ),
            None => (
                state
                    .triggers
                    .iter()
                    .filter(|trigger| trigger.prompts(&agent_id))
                    .count(),
                MAX_PER_AGENT,
                "This chat",
            ),
        };
        if own >= most {
            return Err(format!(
                "{whose} already has {most} triggers; cancel one with {} first",
                sikemux_base::cli::tool_hints::WAIT_CANCEL,
            ));
        }
        if state.triggers.len() >= MAX_TRIGGERS {
            return Err(format!(
                "This host already holds {MAX_TRIGGERS} triggers, so it takes no more"
            ));
        }
        state.next_id += 1;
        let is_class_a = park.is_some() || check.is_some();
        let timezone = matches!(
            rule,
            TriggerWhen::Once { .. } | TriggerWhen::Daily { .. } | TriggerWhen::Every { .. }
        )
        .then(cloud::detect_local_iana_timezone);
        let cloud_id = (!is_class_a).then(cloud::new_cloud_trigger_id);
        let scope_id = (!is_class_a)
            .then(|| cloud::default_scope_id(core))
            .flatten();
        let trigger = Trigger {
            id: state.next_id,
            agent_id: agent_id.clone(),
            board,
            work_project,
            work_id,
            title,
            prompt,
            when: rule,
            next_at,
            hook_id: hook_id.clone(),
            paused: None,
            ci: ci.map(|(watch, _)| watch),
            park: park.clone().map(|(park, _, _)| park),
            rundeck: rundeck.clone().map(|(run, _)| run),
            check,
            watch: watch.clone(),
            mail: mail_watch.clone(),
            external_request: None,
            webhook_filter: webhook_filter.clone(),
            stopped: None,
            set: Some(learned(core, Some(&agent_id))),
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone,
            cloud_id,
            scope_id,
            wait_chaser: false,
            remaining_fires: None,
        };
        state.triggers.push(trigger.clone());
        Ok(trigger)
    });
    let trigger = match added {
        Ok(trigger) => trigger,
        Err(error) => {
            if let Some(hook_id) = hook_id {
                let core = core.clone();
                sikemux_base::runtime::spawn_task(async move {
                    drop(super::super::hooks::remove_hook(&core, &hook_id).await)
                });
            }
            return Err(error);
        }
    };
    show(core, &trigger);
    cloud::sync_put_async(core, &trigger);
    push_reminders::sync_upsert_async(core, &trigger);
    if trigger.ci.is_some() {
        super::super::codehost::ci::start(core);
    }
    let what = match (trigger.work_id, &trigger.board) {
        (Some(id), _) => format!(
            "it starts a new run on standing work #{id} (skipping if paused). It stays after this chat closes."
        ),
        (None, Some(_)) => "it adds a card to this project's board, titled as the trigger with its prompt as the details, which Auto carries when it is on. It stays after this chat closes.".to_owned(),
        (None, None) => "it sends this chat its prompt, as a message you read like any other.".to_owned(),
    };
    let mut answer = serde_json::Map::new();
    answer.insert("trigger".into(), trigger.id.into());
    if let Some((_, shown, at)) = &park {
        answer.insert("note".into(), format!("Once {shown} does what you wait for, {what} It says what happened, so end your turn now rather than waiting or polling. If nothing happens by {}, it fires saying it timed out.", when(*at)).into());
        return Ok(Value::Object(answer));
    }
    if let Some((_, shown)) = &rundeck {
        answer.insert("note".into(), format!("Once {shown} ends, {what} It says how the run ended, so end your turn now rather than waiting or polling. If it has not ended by {}, it fires saying it timed out.", when(trigger.shown_next_at().unwrap_or(now))).into());
        return Ok(Value::Object(answer));
    }
    if let Some(check) = &trigger.check {
        answer.insert("check".into(), check.said().into());
    }
    match (&trigger.when, next_at) {
        (TriggerWhen::Ci { on }, _) => {
            answer.insert("note".into(), format!("Once CI on {on} ends, {what} It says how CI went, so end your turn now rather than waiting or polling.").into());
        }
        (TriggerWhen::Mod { on }, _) => {
            answer.insert("note".into(), format!("Each time anyone but you adds or changes documents in {on}{}, {what} The documents are named, a few seconds of changes at once; read them with mod_read.", match watch.as_ref().is_some_and(on_mod::Watch::filtered) {
                true => " that match where",
                false => "",
            }).into());
        }
        (TriggerWhen::Webhook { url }, _) => {
            answer.insert("url".into(), url.clone().into());
            let filtered = match trigger.webhook_filter.is_some() {
                true => " that matches where",
                false => "",
            };
            answer.insert("note".into(), format!("Each time something posts to url{filtered}, {what} The request comes with it, marked as untrusted. Anyone with the url can fire it, so give it only to the service that needs it.").into());
        }
        (TriggerWhen::Mail { account, summary }, _) => {
            answer.insert("account".into(), account.clone().into());
            answer.insert("filter".into(), summary.clone().into());
            answer.insert("note".into(), format!("Watches `{account}` ({summary}) natively with 0 LLM tokens and 0 browser tabs. When a genuine matching human email arrives (autoresponders and bulk lists ignored), {what} The email comes sanitized in an <untrusted_mail> envelope and marks the waking agent tainted.").into());
        }
        (_, Some(next)) => {
            answer.insert("next".into(), when(next).into());
            answer.insert("nextAt".into(), next.into());
            answer.insert("note".into(), match &trigger.check {
                Some(_) => format!("Each time it comes due its check runs, and only when the check says something other than the last time, {what} check holds what it says now."),
                None => format!("When it fires, {what}"),
            }
            .into());
        }
        (_, None) => {}
    }
    Ok(Value::Object(answer))
}

pub(crate) async fn add_own(
    core: &Arc<Core>,
    params: AddTriggerParams,
) -> Result<RunsAlone, String> {
    let prompt = params.prompt.trim().to_owned();
    if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(format!(
            "What it sends must be 1 to {MAX_PROMPT_CHARS} characters"
        ));
    }
    let title = own_title(params.title.as_deref(), &prompt);
    let (agent_id, board, work_project, work_id) = match params.wakes {
        TriggerWakes::Chat { agent } => {
            if core.names().get(&agent).is_none() || core.workspaces().closed(&agent) {
                return Err("That chat is not open".into());
            }
            (agent, None, None, None)
        }
        TriggerWakes::Project { project } => (
            String::new(),
            Some(super::super::board::project_at(core, &project)?),
            None,
            None,
        ),
        TriggerWakes::Work { project, work_id } => {
            let folder = super::super::board::project_at(core, &project)?;
            super::super::board::standing_trigger_target(core, &folder, work_id)?;
            (String::new(), None, Some(folder), Some(work_id))
        }
    };
    let project_scoped = work_project.clone().or_else(|| board.clone());
    let now = epoch_ms();
    let (rule, next_at, hook_id) = match params.when {
        TriggerOn::Webhook => {
            let hook = super::super::hooks::register_hook(core)
                .await
                .map_err(|error| format!("the webhook could not be made: {error}"))?;
            (
                TriggerWhen::Webhook { url: hook.url },
                None,
                Some(hook.hook_id),
            )
        }
        on => {
            let (rule, at) = own_when(on, now)?;
            (rule, Some(at), None)
        }
    };
    let added = core.triggers().change(|state| {
        let (own, most) = match project_scoped.as_deref() {
            Some(project) => (
                (state.triggers.iter())
                    .filter(|trigger| trigger.project_folder() == Some(project))
                    .count(),
                MAX_PER_BOARD,
            ),
            None => (
                (state.triggers.iter())
                    .filter(|trigger| trigger.prompts(&agent_id))
                    .count(),
                MAX_PER_AGENT,
            ),
        };
        if own >= most {
            return Err(format!("It already has {most} triggers; remove one first"));
        }
        if state.triggers.len() >= MAX_TRIGGERS {
            return Err(format!("This host already holds {MAX_TRIGGERS} triggers"));
        }
        state.next_id += 1;
        let timezone = matches!(
            rule,
            TriggerWhen::Once { .. } | TriggerWhen::Daily { .. } | TriggerWhen::Every { .. }
        )
        .then(cloud::detect_local_iana_timezone);
        let cloud_id = Some(cloud::new_cloud_trigger_id());
        let scope_id = cloud::default_scope_id(core);
        let trigger = Trigger {
            id: state.next_id,
            agent_id,
            board,
            work_project,
            work_id,
            title,
            prompt,
            when: rule,
            next_at,
            hook_id: hook_id.clone(),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            external_request: None,
            webhook_filter: None,
            stopped: None,
            set: Some(learned(core, None)),
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone,
            cloud_id,
            scope_id,
            wait_chaser: false,
            remaining_fires: None,
        };
        state.triggers.push(trigger.clone());
        Ok(trigger)
    });
    let trigger = match added {
        Ok(trigger) => trigger,
        Err(error) => {
            if let Some(hook_id) = hook_id {
                drop(super::super::hooks::remove_hook(core, &hook_id).await);
            }
            return Err(error);
        }
    };
    show(core, &trigger);
    cloud::sync_put_async(core, &trigger);
    push_reminders::sync_upsert_async(core, &trigger);
    Ok(trigger.line())
}

/// Schedules a bounded repeating chaser trigger for a [`sikemux_view::work::WorkWaitBarrier`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn schedule_wait_chaser(
    core: &Core,
    agent_id: &str,
    work_project: &str,
    work_id: u64,
    title: String,
    prompt: String,
    remind_after_secs: u64,
    max_reminders: u32,
) -> Result<u64, String> {
    if !(MIN_EVERY_SECONDS..=MAX_AHEAD_SECONDS).contains(&remind_after_secs) {
        return Err(format!(
            "remindAfterSecs must be between {MIN_EVERY_SECONDS} and {MAX_AHEAD_SECONDS}"
        ));
    }
    if max_reminders == 0 {
        return Err("maxReminders must be at least 1".to_owned());
    }
    let now = epoch_ms();
    let title = own_title(Some(&title), &prompt);
    let next_at = now.saturating_add(remind_after_secs.saturating_mul(1000));
    let added = core.triggers().change(|state| {
        let own = state
            .triggers
            .iter()
            .filter(|trigger| trigger.prompts(agent_id))
            .count();
        if own >= MAX_PER_AGENT {
            return Err(format!(
                "It already has {MAX_PER_AGENT} triggers; remove one first"
            ));
        }
        if state.triggers.len() >= MAX_TRIGGERS {
            return Err(format!("This host already holds {MAX_TRIGGERS} triggers"));
        }
        state.next_id += 1;
        let trigger = Trigger {
            id: state.next_id,
            agent_id: agent_id.to_owned(),
            board: None,
            work_project: Some(work_project.to_owned()),
            work_id: Some(work_id),
            title,
            prompt,
            when: TriggerWhen::Every {
                seconds: remind_after_secs,
            },
            next_at: Some(next_at),
            hook_id: None,
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            external_request: None,
            webhook_filter: None,
            stopped: None,
            set: Some(learned(core, None)),
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: Some(cloud::detect_local_iana_timezone()),
            cloud_id: None,
            scope_id: None,
            wait_chaser: true,
            remaining_fires: Some(max_reminders),
        };
        state.triggers.push(trigger.clone());
        Ok(trigger)
    })?;
    show(core, &added);
    Ok(added.id)
}

/// Validates that `trigger_id` exists, belongs to `folder`, and is not an internal wait chaser
/// before attaching `trigger:<id>` to a `WorkWaitBarrier`.
pub(crate) fn validate_barrier_trigger_ref(
    core: &Core,
    folder: &str,
    trigger_id: u64,
) -> Result<(), String> {
    let project_ids: Vec<String> = (core.workspaces().projects().into_iter())
        .filter(|project| project.path == std::path::Path::new(folder))
        .map(|project| project.id)
        .collect();
    let project_agents: std::collections::HashSet<String> = core
        .workspaces()
        .agents()
        .into_iter()
        .filter(|agent| project_ids.contains(&agent.project))
        .map(|agent| agent.id)
        .collect();
    let state = core.triggers().state.locked();
    let Some(trigger) = state.triggers.iter().find(|t| t.id == trigger_id) else {
        return Err(format!(
            "Trigger #{trigger_id} was not found in this project"
        ));
    };
    if trigger.wait_chaser {
        return Err(format!(
            "Trigger #{trigger_id} is an internal wait chaser and cannot be attached to a wait barrier"
        ));
    }
    let belongs =
        trigger.project_folder() == Some(folder) || project_agents.contains(&trigger.agent_id);
    if !belongs {
        return Err(format!(
            "Trigger #{trigger_id} does not belong to this project"
        ));
    }
    Ok(())
}

/// Cancels a list of trigger IDs (used when wait barriers settle, delegate, or exhaust reminders).
pub(crate) fn cancel_ids(core: &Core, ids: &[u64]) {
    if ids.is_empty() {
        return;
    }
    let removed: Vec<Trigger> = core.triggers().change(|state| {
        let mut gone = Vec::new();
        state.triggers.retain(|trigger| {
            if ids.contains(&trigger.id) {
                gone.push(trigger.clone());
                false
            } else {
                true
            }
        });
        gone
    });
    for trigger in &removed {
        unhook(core, trigger);
        show(core, trigger);
    }
}

fn own_title(given: Option<&str>, prompt: &str) -> String {
    let title = given
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| prompt.lines().next().unwrap_or_default().trim());
    match title.chars().count() > MAX_TITLE_CHARS {
        true => {
            let cut: String = title.chars().take(MAX_TITLE_CHARS - 1).collect();
            format!("{}…", cut.trim_end())
        }
        false => title.to_owned(),
    }
}

fn own_when(on: TriggerOn, now: u64) -> Result<(TriggerWhen, u64), String> {
    let latest = now + MAX_AHEAD_SECONDS * 1000;
    match on {
        TriggerOn::Every { seconds } => {
            if !(MIN_EVERY_SECONDS..=MAX_AHEAD_SECONDS).contains(&seconds) {
                return Err("It must repeat at most once a minute and at least once a year".into());
            }
            Ok((TriggerWhen::Every { seconds }, now + seconds * 1000))
        }
        TriggerOn::Daily { minute, weekdays } => {
            if minute >= 24 * 60
                || weekdays
                    .iter()
                    .any(|day| usize::from(*day) >= WEEKDAYS.len())
            {
                return Err("That is not a time of day on chosen weekdays".into());
            }
            let mut weekdays = weekdays;
            weekdays.sort_unstable();
            weekdays.dedup();
            if weekdays.len() == WEEKDAYS.len() {
                weekdays.clear();
            }
            let at = next_daily(minute, &weekdays, now)
                .ok_or("That time does not come on this host's clock")?;
            Ok((TriggerWhen::Daily { minute, weekdays }, at))
        }
        TriggerOn::Once { at } => {
            if at <= now || at > latest {
                return Err("It must fire later than now and within a year".into());
            }
            Ok((TriggerWhen::Once { at }, at))
        }
        TriggerOn::Webhook => Err("A webhook fires on each request, not at a time".into()),
    }
}

pub(crate) fn list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = crate::server::caller::agent_of(request, "wait_list")?;
    let project = crate::server::caller::project_of(core, request);
    let state = core.triggers().state.locked();
    let mut triggers: Vec<&Trigger> = state
        .triggers
        .iter()
        .filter(|trigger| yours(trigger, &agent_id, &project))
        .collect();
    sikemux_base::sort::by_key(&mut triggers, |trigger| trigger.next_at.unwrap_or(u64::MAX));
    let listed: Vec<Value> = triggers
        .into_iter()
        .map(|trigger| {
            let mut obj = json!({
                "trigger": trigger.id,
                "title": trigger.title,
                "prompt": trigger.prompt,
                "when": trigger.when,
                "board": trigger.board.is_some(),
                "next": trigger.next_at.map(when),
                "nextAt": trigger.next_at,
            });
            if let (Some(map), Some(work_id)) = (obj.as_object_mut(), trigger.work_id) {
                map.insert("work".into(), work_id.into());
            }
            if let (Some(map), Some(stopped)) = (obj.as_object_mut(), trigger.stopped) {
                map.insert("pausedAt".into(), stopped.into());
            }
            if let Some(where_value) = trigger
                .webhook_filter
                .as_ref()
                .map(webhook_filter::WebhookFilter::to_value)
                .or_else(|| trigger.watch.as_ref().and_then(on_mod::Watch::where_value))
            {
                if let Some(map) = obj.as_object_mut() {
                    map.insert("where".into(), where_value);
                }
            }
            obj
        })
        .collect();
    Ok(json!({ "triggers": listed }))
}

pub(crate) fn remove_by_agent(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = crate::server::caller::agent_of(request, "wait_cancel")?;
    let project = crate::server::caller::project_of(core, request);
    let id = request
        .params
        .get("trigger")
        .and_then(Value::as_u64)
        .ok_or(
            "trigger must be the number wait(action: \"schedule\") or wait(action: \"list\") gave",
        )?;
    if remove_where(core, |trigger| {
        trigger.id == id && yours(trigger, &agent_id, &project)
    })
    .is_none()
    {
        return Err(format!(
            "Neither this chat nor its project's board has trigger {id}; wait(action: \"list\") shows them"
        ));
    }
    Ok(json!({ "removed": id }))
}

fn yours(trigger: &Trigger, agent_id: &str, project: &str) -> bool {
    match trigger.project_folder() {
        Some(folder) => folder == project,
        None => trigger.prompts(agent_id),
    }
}

#[cfg(test)]
pub(super) fn yours_for_test(trigger: &Trigger, agent_id: &str, project: &str) -> bool {
    yours(trigger, agent_id, project)
}

pub(crate) fn hold(core: &Arc<Core>, params: HoldTriggerParams) -> bool {
    let now = epoch_ms();
    let held = core.triggers().change(|state| {
        let trigger = state
            .triggers
            .iter_mut()
            .find(|trigger| trigger.id == params.trigger)?;
        match params.paused {
            true => trigger.stopped = trigger.stopped.or(Some(now)),
            false if trigger.stopped.take().is_some() => {
                if let Some(due) = trigger.next_at.filter(|due| *due <= now) {
                    trigger.next_at = next_after(&trigger.when, due, now).or(Some(now));
                }
            }
            false => {}
        }
        Some(trigger.clone())
    });
    let Some(trigger) = held else {
        return false;
    };
    show(core, &trigger);
    cloud::sync_patch_enabled_async(core, &trigger);
    if params.paused {
        push_reminders::sync_cancel_async(core, &trigger);
    } else {
        push_reminders::sync_upsert_async(core, &trigger);
    }
    true
}

pub(crate) fn for_playbook(core: &Core, project: &str) -> Vec<RunsAlone> {
    let state = core.triggers().state.locked();
    let mut lines: Vec<(Option<u64>, RunsAlone)> = state
        .triggers
        .iter()
        .filter(|trigger| match trigger.project_folder() {
            Some(folder) => folder == project,
            None => core
                .names()
                .get(&trigger.agent_id)
                .is_some_and(|named| named.project == project),
        })
        .map(|trigger| (trigger.next_at, trigger.line()))
        .collect();
    lines.sort_by_key(|(next, _)| next.unwrap_or(u64::MAX));
    lines.into_iter().map(|(_, line)| line).collect()
}

pub(crate) fn remove(core: &Arc<Core>, id: u64) -> bool {
    remove_where(core, |trigger| trigger.id == id).is_some()
}

/// Registers an active external magic approval link wait trigger bound to `agent_id`.
pub(crate) fn add_external_request_watch(
    core: &Arc<Core>,
    agent_id: &str,
    hook_id: &str,
    watch: super::super::external_requests::ExternalRequestWatch,
) -> Result<u64, String> {
    let title = watch.wait_label();
    let trigger = core.triggers().change(|state| {
        let own = state
            .triggers
            .iter()
            .filter(|trigger| trigger.prompts(agent_id))
            .count();
        if own >= MAX_PER_AGENT {
            return Err(format!(
                "This chat already has {MAX_PER_AGENT} triggers; cancel one with {} first",
                sikemux_base::cli::tool_hints::WAIT_CANCEL,
            ));
        }
        if state.triggers.len() >= MAX_TRIGGERS {
            return Err(format!(
                "This host already holds {MAX_TRIGGERS} triggers, so it takes no more"
            ));
        }
        state.next_id += 1;
        // Never persist or expose the raw webhook secret URL in trigger listings/state;
        // external request callbacks are dispatched internally by `hook_id`.
        let trigger = Trigger {
            id: state.next_id,
            agent_id: agent_id.to_owned(),
            board: None,
            work_project: None,
            work_id: None,
            title,
            prompt: "External magic approval link response received.".to_owned(),
            when: TriggerWhen::Webhook {
                url: format!("external_request:{}", watch.root_request_id),
            },
            next_at: None,
            hook_id: Some(hook_id.to_owned()),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            external_request: Some(watch),
            webhook_filter: None,
            stopped: None,
            set: Some(learned(core, Some(agent_id))),
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: None,
            cloud_id: None,
            scope_id: None,
            wait_chaser: false,
            remaining_fires: None,
        };
        state.triggers.push(trigger.clone());
        Ok(trigger)
    })?;
    show(core, &trigger);
    Ok(trigger.id)
}

/// Lists active external magic approval link watches visible to `agent_id` / `project`.
pub(crate) fn list_external_requests(
    core: &Core,
    agent_id: &str,
    project: &str,
) -> Vec<(u64, super::super::external_requests::ExternalRequestWatch)> {
    let state = core.triggers().state.locked();
    state
        .triggers
        .iter()
        .filter(|trigger| {
            trigger.external_request.is_some()
                && (yours(trigger, agent_id, project)
                    || trigger
                        .external_request
                        .as_ref()
                        .and_then(|w| w.work_project.as_deref())
                        == Some(project))
        })
        .filter_map(|trigger| {
            trigger
                .external_request
                .clone()
                .map(|watch| (trigger.id, watch))
        })
        .collect()
}

/// Removes an active external magic approval link watch matching `request_id` (or its root id).
pub(crate) fn remove_external_request_watch(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    request_id: &str,
) -> Option<(u64, super::super::external_requests::ExternalRequestWatch)> {
    let removed = remove_where(core, |trigger| {
        let Some(watch) = trigger.external_request.as_ref() else {
            return false;
        };
        let owned =
            yours(trigger, agent_id, project) || watch.work_project.as_deref() == Some(project);
        owned && (watch.request_id == request_id || watch.root_request_id == request_id)
    })?;
    removed.external_request.map(|watch| (removed.id, watch))
}

pub(super) fn remove_where(
    core: &Arc<Core>,
    matches: impl Fn(&Trigger) -> bool,
) -> Option<Trigger> {
    let removed = core.triggers().change(|state| {
        let at = state.triggers.iter().position(&matches)?;
        Some(state.triggers.remove(at))
    })?;
    unhook(core, &removed);
    show(core, &removed);
    Some(removed)
}

/// Atomically removes a trigger and marks it in-flight so the agent stays waited during delivery.
pub(super) fn take_for_firing(
    core: &Arc<Core>,
    matches: impl Fn(&Trigger) -> bool,
) -> Option<(Trigger, Option<FiringGuard>)> {
    let (removed, in_flight) = core.triggers().change(|state| {
        let at = state.triggers.iter().position(&matches)?;
        let trigger = state.triggers.remove(at);
        let in_flight = state.start_firing(core, &trigger);
        Some((trigger, in_flight))
    })?;
    unhook(core, &removed);
    show(core, &removed);
    Some((removed, in_flight))
}

#[cfg(test)]
pub(crate) fn take_first_for_firing(core: &Arc<Core>, agent_id: &str) -> Option<FiringGuard> {
    take_for_firing(core, |trigger| trigger.prompts(agent_id)).and_then(|(_, guard)| guard)
}

pub(crate) fn seed(core: &Core, feed: &super::super::chat::feed::Feed, agent_id: &str) {
    feed.set_triggers(core.triggers().shown(agent_id));
}

fn text(params: &Value, key: &str, max: usize) -> Result<String, String> {
    let value = params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} must be text"))?;
    if value.chars().count() > max {
        return Err(format!("{key} must be at most {max} characters"));
    }
    Ok(value.to_owned())
}

pub(super) fn unhook(core: &Core, trigger: &Trigger) {
    cloud::sync_delete_async(core, trigger);
    push_reminders::sync_cancel_async(core, trigger);
    if let Some(arc) = core.arc() {
        let poller_key = trigger
            .ci
            .as_ref()
            .map(ci::CiWatch::poller_key)
            .or_else(|| {
                trigger
                    .rundeck
                    .as_ref()
                    .map(rundeck::RundeckRun::poller_key)
            });
        if let Some(poller_key) = poller_key {
            let scope_id = cloud::poller_scope_id(core, Some(trigger));
            if let Some(record) = core.leases().get_poller(&scope_id, &poller_key) {
                let epoch = record.fencing_epoch;
                tokio::spawn(async move {
                    arc.leases()
                        .release_poller(&arc, &scope_id, &poller_key, epoch)
                        .await;
                });
            }
        }
    }
    if let (Some(hook_id), Some(core)) = (trigger.hook_id.clone(), core.arc()) {
        tokio::spawn(async move {
            if let Err(error) = super::super::hooks::remove_hook(&core, &hook_id).await {
                eprintln!(
                    "sikemux core: webhook {hook_id} was not taken off the accounts server: {error}"
                );
            }
        });
    }
}

fn given(params: &Value, key: &str) -> bool {
    params.get(key).is_some_and(|value| !value.is_null())
}

fn when_of(params: &Value, now: u64) -> Result<(TriggerWhen, u64), String> {
    let given: Vec<&str> = TIMES.into_iter().filter(|key| given(params, key)).collect();
    let [key] = given.as_slice() else {
        return Err("Give exactly one of in, at, every or daily, or webhook: true".into());
    };
    let value = &params[*key];
    let latest = now + MAX_AHEAD_SECONDS * 1000;
    match *key {
        "in" => {
            let seconds = seconds(value, "in")?;
            let at = now + seconds * 1000;
            Ok((TriggerWhen::Once { at }, at))
        }
        "at" => {
            let at = value
                .as_str()
                .and_then(|text| OffsetDateTime::parse(text, &Rfc3339).ok())
                .ok_or("at must be a time such as 2026-10-28T09:30:00+05:30")?;
            let at = u64::try_from(at.unix_timestamp())
                .ok()
                .and_then(|seconds| seconds.checked_mul(1000))
                .filter(|at| *at > now)
                .ok_or("at must be later than now")?;
            if at > latest {
                return Err("at must be within a year".into());
            }
            Ok((TriggerWhen::Once { at }, at))
        }
        "every" => {
            let seconds = seconds(value, "every")?;
            Ok((TriggerWhen::Every { seconds }, now + seconds * 1000))
        }
        _ => {
            let (minute, weekdays) = daily(value, params.get("weekdays"))?;
            let at = next_daily(minute, &weekdays, now)
                .ok_or("That time does not come on this host's clock")?;
            Ok((TriggerWhen::Daily { minute, weekdays }, at))
        }
    }
}

fn seconds(value: &Value, key: &str) -> Result<u64, String> {
    value
        .as_u64()
        .filter(|seconds| (MIN_EVERY_SECONDS..=MAX_AHEAD_SECONDS).contains(seconds))
        .ok_or_else(|| {
            format!("{key} must be a whole number of seconds from {MIN_EVERY_SECONDS} to a year")
        })
}

fn daily(value: &Value, weekdays: Option<&Value>) -> Result<(u32, Vec<u8>), String> {
    let minute = value
        .as_str()
        .and_then(|text| text.split_once(':'))
        .and_then(|(hour, minute)| Some((hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?)))
        .filter(|(hour, minute)| *hour < 24 && *minute < 60)
        .map(|(hour, minute)| hour * 60 + minute)
        .ok_or("daily must be a time on this host's clock such as 09:30")?;
    let mut days = Vec::new();
    for day in weekdays.and_then(Value::as_array).into_iter().flatten() {
        let day = day
            .as_str()
            .map(str::to_lowercase)
            .and_then(|day| WEEKDAYS.iter().position(|known| day.starts_with(known)))
            .ok_or("weekdays must be days such as mon, tue or sat")?;
        days.push(day as u8);
    }
    days.sort_unstable();
    days.dedup();
    if days.len() == WEEKDAYS.len() {
        days.clear();
    }
    Ok((minute, days))
}
