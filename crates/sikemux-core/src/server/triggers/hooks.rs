use std::sync::Arc;

use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::{FiredRequest, RequestHeader, TriggerWhen};

use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::board::goal::learned;
use super::super::chat::reset::when;
use super::super::Core;
use super::api::{remove_where, take_for_firing};
use super::dispatch::{fire, on_board, on_work, show};
use super::{
    ci, github, park, Firing, Trigger, MAX_HELD_REQUESTS, MAX_REQUEST_BYTES, MAX_TRIGGERS,
};

pub(crate) fn park_in_line(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    cwd: &str,
    command: &str,
) {
    line_left(core, agent_id, cwd, command);
    let now = epoch_ms();
    let at = now + park::DEFAULT_TIMEOUT_SECONDS * 1000;
    let park = park::Park::in_line(core, project, cwd, command);
    let trigger = core.triggers().change(|state| {
        state.next_id += 1;
        let trigger = Trigger {
            id: state.next_id,
            agent_id: agent_id.to_owned(),
            board: None,
            work_project: None,
            work_id: None,
            title: format!("{command} in line"),
            prompt: format!("Your turn for `{command}` came on this host."),
            when: TriggerWhen::Once { at },
            next_at: Some(at),
            hook_id: None,
            paused: None,
            ci: None,
            park: Some(park),
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            external_request: None,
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
        trigger
    });
    show(core, &trigger);
}

pub(crate) fn park_for_thing(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    name: &str,
    label: &str,
) {
    let mine = |trigger: &Trigger| {
        trigger.agent_id == agent_id
            && (trigger.park.as_ref()).is_some_and(|park| park.is_thing(project, name))
    };
    remove_where(core, mine);
    let at = epoch_ms() + park::DEFAULT_TIMEOUT_SECONDS * 1000;
    let park = park::Park::for_thing(core, project, name);
    let trigger = core.triggers().change(|state| {
        state.next_id += 1;
        let trigger = Trigger {
            id: state.next_id,
            agent_id: agent_id.to_owned(),
            board: None,
            work_project: None,
            work_id: None,
            title: label.to_owned(),
            prompt: format!("{label} is free for you now."),
            when: TriggerWhen::Once { at },
            next_at: Some(at),
            hook_id: None,
            paused: None,
            ci: None,
            park: Some(park),
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            external_request: None,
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
        trigger
    });
    show(core, &trigger);
}

pub(crate) fn in_use_freed(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    name: &str,
    label: &str,
) {
    let parked = |trigger: &Trigger| {
        trigger.agent_id == agent_id
            && (trigger.park.as_ref()).is_some_and(|park| park.is_thing(project, name))
    };
    let Some((mut trigger, in_flight)) = take_for_firing(core, parked) else {
        return;
    };
    trigger.prompt = format!(
        "{label} is free for you now. Call hold with \"{name}\" to take it: Sikemux keeps it for you {} s, then hands it to the next in line.",
        super::super::line::ROOM_KEPT_MS / 1000
    );
    core.spawn(fire(
        core.clone(),
        Firing {
            trigger,
            late: None,
            last: true,
            request: None,
            in_flight,
        },
    ));
}

pub(crate) fn line_turn_came(core: &Arc<Core>, agent_id: &str, cwd: &str, command: &str) {
    let parked = |trigger: &Trigger| {
        trigger.agent_id == agent_id
            && (trigger.park.as_ref()).is_some_and(|park| park.is_line(cwd, command))
    };
    let Some((mut trigger, in_flight)) = take_for_firing(core, parked) else {
        return;
    };
    trigger.prompt = format!(
        "Your turn for `{command}` came on this host. Run it again now, in {cwd}: the host keeps room for it for {} s, then gives the room to the next in line.",
        super::super::line::ROOM_KEPT_MS / 1000
    );
    core.spawn(fire(
        core.clone(),
        Firing {
            trigger,
            late: None,
            last: true,
            request: None,
            in_flight,
        },
    ));
}

pub(crate) fn line_left(core: &Arc<Core>, agent_id: &str, cwd: &str, command: &str) {
    remove_where(core, |trigger: &Trigger| {
        trigger.agent_id == agent_id
            && (trigger.park.as_ref()).is_some_and(|park| park.is_line(cwd, command))
    });
}

pub(crate) fn mod_removed(core: &Arc<Core>, mod_id: &str) {
    if !core.triggers().watched.locked().contains(mod_id) {
        return;
    }
    let on_it = |trigger: &Trigger| {
        trigger
            .watch
            .as_ref()
            .is_some_and(|watch| watch.is_on(mod_id))
    };
    let gone: Vec<Trigger> = core.triggers().change(|state| {
        let (gone, kept) = std::mem::take(&mut state.triggers)
            .into_iter()
            .partition(on_it);
        state.triggers = kept;
        gone
    });
    gone.iter().for_each(|trigger| show(core, trigger));
}

pub(crate) fn pushed(
    core: &super::super::Core,
    dir: &std::path::Path,
    agents: &[String],
    tip: &str,
) {
    let (Some(core), Ok(runtime)) = (core.arc(), tokio::runtime::Handle::try_current()) else {
        return;
    };
    let (dir, agents, tip) = (
        dir.to_string_lossy().into_owned(),
        agents.to_vec(),
        tip.to_owned(),
    );
    runtime.spawn(async move {
        if let Some(watch) = ci::after_push(&core, dir, agents, tip).await {
            watch_after_push(&core, watch);
        }
    });
}

fn watch_after_push(core: &Arc<Core>, watch: ci::CiWatch) {
    let now = epoch_ms();
    core.triggers().change(|state| {
        let mut same_run = None;
        for (at, trigger) in state.triggers.iter_mut().enumerate() {
            let Some(other) = trigger.ci.as_mut().filter(|other| other.after_push()) else {
                continue;
            };
            match other.same_run(&watch) {
                true => same_run = Some(at),
                false if other.same_repo(&watch) => other.forget(watch.pushed_by()),
                false => {}
            }
        }
        match (same_run, watch.pushed_by().first().cloned()) {
            (Some(at), _) => {
                let same = state.triggers.get_mut(at).and_then(|same| same.ci.as_mut());
                if let Some(other) = same {
                    other.join(watch.pushed_by());
                }
            }
            (None, Some(agent_id)) if state.triggers.len() < MAX_TRIGGERS => {
                state.next_id += 1;
                state.triggers.push(Trigger {
                    id: state.next_id,
                    agent_id,
                    board: None,
                    work_project: None,
                    work_id: None,
                    title: format!("CI after the push of {}", watch.shown()),
                    prompt: String::new(),
                    when: TriggerWhen::Ci { on: watch.shown() },
                    next_at: Some(now + watch.look_again_ms()),
                    hook_id: None,
                    paused: None,
                    ci: Some(watch),
                    park: None,
                    rundeck: None,
                    check: None,
                    watch: None,
                    mail: None,
                    external_request: None,
                    webhook_filter: None,
                    stopped: None,
                    set: None,
                    held: Vec::new(),
                    held_prompts: Vec::new(),
                    dropped: 0,
                    from_github: false,
                    timezone: None,
                    cloud_id: None,
                    scope_id: None,
                    wait_chaser: false,
                    remaining_fires: None,
                });
            }
            (None, _) => {}
        }
        state.triggers.retain(|trigger| {
            !(trigger.ci.as_ref()).is_some_and(|ci| ci.after_push() && ci.pushed_by().is_empty())
        });
    });
    core.changed(What::Read(super::super::changed::Topic::Playbook));
    super::super::codehost::ci::start(core);
}

pub(crate) struct HookDelivery {
    pub hook_id: String,
    pub delivery_id: String,
    pub received_at: u64,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub query: String,
    pub body: Vec<u8>,
    pub scope_id: Option<String>,
}

/// Deduplicates and dispatches an incoming webhook delivery to its trigger or board.
pub(crate) fn delivered(core: &Arc<Core>, delivery: HookDelivery) -> Result<(), String> {
    if core.host_mode().is_draining_or_standby() {
        return Err("host is draining or on standby".into());
    }
    let find_active = || {
        core.triggers()
            .state
            .locked()
            .triggers
            .iter()
            .find(|trigger| trigger.hook_id.as_deref() == Some(delivery.hook_id.as_str()))
            .cloned()
    };
    let trigger = match find_active() {
        Some(trigger) => trigger,
        None => {
            if core.triggers().has_mirrored_hook(&delivery.hook_id) {
                return Err(format!(
                    "webhook {} belongs to a mirrored trigger hosted elsewhere",
                    delivery.hook_id
                ));
            }
            // Re-check active triggers once in case `kept_here` promoted the hook mid-flight.
            match find_active() {
                Some(trigger) => trigger,
                None => {
                    // Scope-owned webhooks outlive any single host: never delete the remote URL
                    // just because this host does not have the local trigger loaded.
                    if delivery.scope_id.is_some() {
                        return Err(format!(
                            "scope webhook {} has no local trigger on this host",
                            delivery.hook_id
                        ));
                    }
                    let core = core.clone();
                    sikemux_base::runtime::spawn_task(async move {
                        drop(super::super::hooks::remove_hook(&core, &delivery.hook_id).await)
                    });
                    return Ok(());
                }
            }
        }
    };
    let project_identity = trigger
        .project_folder()
        .and_then(|folder| {
            core.workspaces()
                .projects()
                .into_iter()
                .find(|project| project.path.as_os_str() == folder)
                .and_then(|project| project.identity)
        })
        .unwrap_or_else(|| {
            trigger
                .project_folder()
                .unwrap_or(trigger.agent_id.as_str())
                .to_owned()
        });
    if let Some(folder) = trigger.project_folder() {
        if super::dispatch::project_lease_epoch_for_firing(core, folder, epoch_ms()).is_none() {
            return Err(format!(
                "project {folder} has no active execution lease on this host"
            ));
        }
    }
    let seen_at = if delivery.received_at > 0 {
        delivery.received_at
    } else {
        epoch_ms()
    };
    if !core.triggers().first_time(
        &project_identity,
        trigger.id,
        &delivery.delivery_id,
        seen_at,
    ) {
        return Ok(());
    }
    let from_github =
        (delivery.headers.iter()).any(|(name, _)| name.eq_ignore_ascii_case("x-github-event"));
    if from_github && !trigger.from_github {
        core.triggers().change(|state| {
            if let Some(kept) = (state.triggers.iter_mut()).find(|kept| kept.id == trigger.id) {
                kept.from_github = true;
            }
        });
        core.changed(What::Read(super::super::changed::Topic::Playbook));
    }
    if trigger
        .webhook_filter
        .as_ref()
        .is_some_and(|filter| !filter.matches(&delivery.headers, &delivery.body))
    {
        return Ok(());
    }
    if let Some(watch) = trigger.external_request.clone() {
        if trigger.stopped.is_some() {
            return Ok(());
        }
        let outcome =
            super::super::external_requests::process_callback(core, trigger.id, &watch, &delivery);
        if outcome.ignored {
            return Ok(());
        }
        if outcome.terminal {
            let (mut firing_trigger, in_flight) =
                match take_for_firing(core, |kept| kept.id == trigger.id) {
                    Some(taken) => taken,
                    None => (trigger.clone(), None),
                };
            firing_trigger.prompt = outcome.prompt;
            let firing = Firing {
                trigger: firing_trigger,
                late: None,
                last: true,
                request: None,
                in_flight,
            };
            sikemux_base::runtime::spawn_task(fire(core.clone(), firing));
            return Ok(());
        }
        if let Some(updated) = outcome.updated_watch {
            let updated_title = updated.wait_label();
            core.triggers().change(|state| {
                if let Some(kept) = state.triggers.iter_mut().find(|k| k.id == trigger.id) {
                    kept.external_request = Some(updated);
                    kept.title = updated_title;
                }
            });
        }
        if trigger.paused.is_some() {
            core.triggers().change(|state| {
                let Some(kept) = state.triggers.iter_mut().find(|k| k.id == trigger.id) else {
                    return;
                };
                kept.held_prompts.push(outcome.prompt);
                if kept.held_prompts.len() > MAX_HELD_REQUESTS {
                    kept.held_prompts.remove(0);
                    kept.dropped += 1;
                }
            });
            return Ok(());
        }
        let guard = core.triggers().begin_firing(core, &trigger);
        let mut firing_trigger = trigger.clone();
        firing_trigger.prompt = outcome.prompt;
        let firing = Firing {
            trigger: firing_trigger,
            late: None,
            last: false,
            request: None,
            in_flight: guard,
        };
        sikemux_base::runtime::spawn_task(fire(core.clone(), firing));
        return Ok(());
    }
    if trigger.paused.is_some() && trigger.stopped.is_none() && trigger.work_id.is_none() {
        let request = fired_request(delivery);
        core.triggers().change(|state| {
            let Some(kept) = (state.triggers.iter_mut()).find(|kept| kept.id == trigger.id) else {
                return;
            };
            kept.held.push(request);
            if kept.held.len() > MAX_HELD_REQUESTS {
                kept.held.remove(0);
                kept.dropped += 1;
            }
        });
        return Ok(());
    }
    if trigger.rests() {
        return Ok(());
    }
    if let (Some(project), Some(work_id)) = (trigger.work_project.clone(), trigger.work_id) {
        let request = fired_request(delivery);
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            on_work(core, &trigger, &project, work_id, Some(&request)).await
        });
        return Ok(());
    }
    if let Some(project) = trigger.board.clone() {
        let subject = match github::read(&delivery.headers, &delivery.body) {
            github::Read::Quiet => return Ok(()),
            github::Read::About(subject) => subject,
            github::Read::Elsewhere => generic_subject(&delivery.headers, &delivery.body),
        };
        let request = fired_request(delivery);
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            on_board(core, &trigger, &project, Some(&request), subject).await
        });
        return Ok(());
    }
    let in_flight = core.triggers().begin_firing(core, &trigger);
    let firing = Firing {
        trigger,
        late: None,
        last: false,
        request: Some(fired_request(delivery)),
        in_flight,
    };
    sikemux_base::runtime::spawn_task(fire(core.clone(), firing));
    Ok(())
}

/// Extracts domain-agnostic correlation keys and human subject title from structured non-GitHub
/// webhook JSON payloads (e.g. Sentry issues, Linear issues, Stripe objects, or explicit
/// `subjectKey`/`subject_key` envelopes).
pub(super) fn generic_subject(
    _headers: &[(String, String)],
    body: &[u8],
) -> Option<crate::server::board::Subject> {
    let json: Value = serde_json::from_slice(body).ok()?;
    let text = |path: &str| {
        json.pointer(path)
            .and_then(Value::as_str)
            .map(crate::text::one_line)
            .filter(|line| !line.is_empty())
    };
    // Explicit domain-agnostic `subjectKey` / `subject_key`
    if let Some(key) = text("/subjectKey").or_else(|| text("/subject_key")) {
        let title = text("/title").or_else(|| text("/subject"));
        return Some(crate::server::board::Subject {
            about: key.clone(),
            head: None,
            keys: vec![key],
            title,
        });
    }
    // Sentry issue alert webhook
    if let Some(short_id) = text("/data/issue/shortId").or_else(|| text("/data/event/issue_id")) {
        let issue_title = text("/data/issue/title").or_else(|| text("/data/event/title"));
        let title = match issue_title {
            Some(t) => Some(format!("{short_id}: {t}")),
            None => Some(format!("Sentry issue {short_id}")),
        };
        return Some(crate::server::board::Subject {
            about: short_id.clone(),
            head: None,
            keys: vec![format!("sentry:issue:{short_id}")],
            title,
        });
    }
    // Linear webhook
    if let Some(identifier) = text("/data/identifier") {
        let issue_title = text("/data/title");
        let title = match issue_title {
            Some(t) => Some(format!("{identifier}: {t}")),
            None => Some(identifier.clone()),
        };
        return Some(crate::server::board::Subject {
            about: identifier.clone(),
            head: None,
            keys: vec![format!("linear:{identifier}")],
            title,
        });
    }
    // Stripe webhook (`data.object.object` + `data.object.id`)
    if let (Some(kind), Some(obj_id)) = (text("/data/object/object"), text("/data/object/id")) {
        let detail = text("/data/object/number")
            .or_else(|| text("/data/object/description"))
            .or_else(|| text("/type"));
        let title = match detail {
            Some(d) => Some(format!("Stripe {kind} {obj_id}: {d}")),
            None => Some(format!("Stripe {kind} {obj_id}")),
        };
        let key = format!("stripe:{kind}:{obj_id}");
        return Some(crate::server::board::Subject {
            about: key.clone(),
            head: None,
            keys: vec![key],
            title,
        });
    }
    None
}

fn fired_request(delivery: HookDelivery) -> FiredRequest {
    let (sender, github_summary) = github::named(&delivery.headers, &delivery.body);
    let summary = github_summary
        .or_else(|| generic_subject(&delivery.headers, &delivery.body).and_then(|sub| sub.title));
    let mut body = String::from_utf8_lossy(&delivery.body).into_owned();
    if body.len() > MAX_REQUEST_BYTES {
        let mut cut = MAX_REQUEST_BYTES;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
        body.push_str("\n[the rest of the body was cut]");
    }
    FiredRequest {
        method: delivery.method,
        received: when(delivery.received_at),
        query: delivery.query,
        headers: delivery
            .headers
            .into_iter()
            .map(|(name, value)| RequestHeader { name, value })
            .collect(),
        body,
        body_tree: None,
        sender,
        summary,
    }
}
