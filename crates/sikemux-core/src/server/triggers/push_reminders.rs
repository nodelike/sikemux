//! Non-blocking mirror of user-facing timed triggers to `server/api` push reminders
//! (`/v1/triggers/reminders`) and immediate host acks on local firing to prevent double pushes.

use std::sync::Arc;

use reqwest::Method;
use sikemux_accounts::triggers::{PushReminderAck, PushReminderAckResult, PushReminderUpsert};
use sikemux_process::sync::Locked;
use sikemux_view::chat::TriggerWhen;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::server::account::api::{as_host, host_request};
use crate::server::parts::Parts;
use crate::server::pii_scrub::scrub_pii;
use crate::server::remote_state::RemoteParts;

use super::super::Core;
use super::{cloud, Trigger};

const MAX_REMINDER_TITLE_CHARS: usize = 120;
const MAX_REMINDER_BODY_CHARS: usize = 240;
/// Only hourly-or-slower `Every` schedules auto-rearm on the server while the host sleeps;
/// faster intervals mirror only the next single due slot so sleeping hosts never spam phones.
const MIN_SERVER_REARM_EVERY_SECS: u64 = 3600;
const FALLBACK_TITLE: &str = "Reminder";
const FALLBACK_BODY: &str = "Scheduled reminder on your host is due";

/// Returns whether `trigger` is a user-facing timed trigger eligible for offline push reminders.
pub(super) fn is_candidate(trigger: &Trigger) -> bool {
    if trigger.wait_chaser
        || trigger.park.is_some()
        || trigger.ci.is_some()
        || trigger.rundeck.is_some()
        || trigger.check.is_some()
    {
        return false;
    }
    matches!(
        trigger.when,
        TriggerWhen::Once { .. } | TriggerWhen::Daily { .. } | TriggerWhen::Every { .. }
    )
}

/// Stable identifier sent to `/v1/triggers/reminders` for a trigger on this host.
pub(super) fn trigger_id(trigger: &Trigger) -> String {
    trigger
        .cloud_id
        .clone()
        .unwrap_or_else(|| format!("local:{}", trigger.id))
}

/// Deterministic occurrence key matching `server/api`'s `defaultReminderDedupKey`.
pub(super) fn dedup_key(host_id: &str, id: &str, fire_at_ms: u64) -> String {
    format!("rem:{host_id}:{id}:{fire_at_ms}")
}

/// Converts a repeating trigger schedule into a server-recognized cron expression when appropriate.
pub(super) fn cron_expr(when: &TriggerWhen) -> Option<String> {
    match when {
        TriggerWhen::Daily { minute, weekdays } => {
            let hour = minute / 60;
            let min = minute % 60;
            let dow = if weekdays.is_empty() {
                "*".to_owned()
            } else {
                weekdays
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            };
            Some(format!("{min} {hour} * * {dow}"))
        }
        TriggerWhen::Every { seconds } if *seconds >= MIN_SERVER_REARM_EVERY_SECS => {
            Some(format!("@every:{seconds}s"))
        }
        _ => None,
    }
}

pub(super) fn format_rfc3339_ms(epoch_ms: u64) -> Option<String> {
    let nanos = i128::from(epoch_ms).checked_mul(1_000_000)?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()?
        .format(&Rfc3339)
        .ok()
}

fn sanitize_line(raw: &str, max_chars: usize, fallback: &str) -> String {
    let scrubbed = scrub_pii(raw).text;
    let collapsed = scrubbed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let clipped = crate::text::clipped_line(collapsed, max_chars);
    if clipped.trim().is_empty() {
        fallback.to_owned()
    } else {
        clipped
    }
}

/// Builds a `PushReminderUpsert` payload for a live user-facing timed trigger.
pub(super) fn build_upsert_payload(core: &Core, trigger: &Trigger) -> Option<PushReminderUpsert> {
    if !is_candidate(trigger) || trigger.stopped.is_some() {
        return None;
    }
    let fire_at_ms = trigger.next_at?;
    let fire_at = format_rfc3339_ms(fire_at_ms)?;
    let host_id = core.remote().core_id()?;
    let id = trigger_id(trigger);
    let timezone = trigger
        .timezone
        .as_deref()
        .filter(|tz| cloud::is_valid_iana_timezone(tz))
        .map(str::to_owned)
        .unwrap_or_else(cloud::detect_local_iana_timezone);

    Some(PushReminderUpsert {
        host_id: Some(host_id.clone()),
        trigger_id: id.clone(),
        title: sanitize_line(&trigger.title, MAX_REMINDER_TITLE_CHARS, FALLBACK_TITLE),
        body: sanitize_line(&trigger.prompt, MAX_REMINDER_BODY_CHARS, FALLBACK_BODY),
        fire_at,
        cron_expr: cron_expr(&trigger.when),
        timezone: Some(timezone),
        dedup_key: Some(dedup_key(&host_id, &id, fire_at_ms)),
    })
}

/// Builds a `PushReminderAck` payload when this host fires a timed trigger locally.
pub(super) fn build_ack_payload(
    core: &Core,
    trigger: &Trigger,
    due_at_ms: u64,
    next_fire_ms: Option<u64>,
) -> Option<(String, PushReminderAck)> {
    if !is_candidate(trigger) {
        return None;
    }
    let host_id = core.remote().core_id()?;
    let id = trigger_id(trigger);
    let next_fire_at = next_fire_ms.and_then(format_rfc3339_ms);
    let next_dedup_key = next_fire_ms
        .filter(|_| next_fire_at.is_some())
        .map(|next| dedup_key(&host_id, &id, next));

    Some((
        id.clone(),
        PushReminderAck {
            host_id: Some(host_id.clone()),
            dedup_key: Some(dedup_key(&host_id, &id, due_at_ms)),
            next_fire_at,
            next_dedup_key,
        },
    ))
}

/// Non-blocking best-effort PUT to `/v1/triggers/reminders`. Strict no-op when signed out.
pub(super) fn sync_upsert_async(core: &Arc<Core>, trigger: &Trigger) {
    if core.servers().primary().remote.signed_in_api().is_none() {
        return;
    }
    let Some(payload) = build_upsert_payload(core, trigger) else {
        return;
    };
    let Ok(body) = serde_json::to_value(&payload) else {
        return;
    };
    let trigger_id = payload.trigger_id;
    let core = core.clone();
    tokio::spawn(async move {
        if let Err(error) =
            host_request(&core, Method::PUT, "/v1/triggers/reminders", Some(body)).await
        {
            eprintln!("sikemux core: push reminder {trigger_id} mirror deferred: {error}");
        }
    });
}

/// Non-blocking best-effort POST to `/v1/triggers/reminders/{id}/ack` when firing locally.
/// If the host woke after the server already fired the previous occurrence (`acked == false`),
/// mirrors `next_fire_ms` via PUT so repeating schedules stay armed on the server.
pub(super) fn sync_ack_async(
    core: &Arc<Core>,
    trigger: &Trigger,
    due_at_ms: u64,
    next_fire_ms: Option<u64>,
) {
    if core.servers().primary().remote.signed_in_api().is_none() {
        return;
    }
    let Some((id, payload)) = build_ack_payload(core, trigger, due_at_ms, next_fire_ms) else {
        return;
    };
    let Ok(body) = serde_json::to_value(&payload) else {
        return;
    };
    let fallback_upsert = next_fire_ms.and_then(|next| {
        let mut next_trigger = trigger.clone();
        next_trigger.next_at = Some(next);
        let upsert = build_upsert_payload(core, &next_trigger)?;
        serde_json::to_value(&upsert).ok()
    });
    let core = core.clone();
    tokio::spawn(async move {
        let path = format!("/v1/triggers/reminders/{id}/ack");
        match as_host::<PushReminderAckResult>(&core, Method::POST, &path, Some(body)).await {
            Ok(result) => {
                if !result.acked {
                    if let Some(upsert_body) = fallback_upsert {
                        if let Err(error) = host_request(
                            &core,
                            Method::PUT,
                            "/v1/triggers/reminders",
                            Some(upsert_body),
                        )
                        .await
                        {
                            eprintln!(
                                "sikemux core: push reminder {id} post-ack mirror deferred: {error}"
                            );
                        }
                    }
                }
            }
            Err(error) => {
                eprintln!("sikemux core: push reminder {id} ack deferred: {error}");
            }
        }
    });
}

/// Non-blocking best-effort DELETE to `/v1/triggers/reminders/{id}` on cancel or pause.
pub(super) fn sync_cancel_async(core: &Core, trigger: &Trigger) {
    if !is_candidate(trigger) || core.servers().primary().remote.signed_in_api().is_none() {
        return;
    }
    let Some(core) = core.arc() else {
        return;
    };
    let id = trigger_id(trigger);
    tokio::spawn(async move {
        let path = format!("/v1/triggers/reminders/{id}");
        if let Err(error) = host_request(&core, Method::DELETE, &path, None).await {
            eprintln!("sikemux core: push reminder {id} cancel deferred: {error}");
        }
    });
}

/// Non-blocking startup sync so active timed triggers persisted before restart are mirrored.
pub(super) fn sync_all_active_async(core: &Arc<Core>) {
    if core.servers().primary().remote.signed_in_api().is_none() {
        return;
    }
    let payloads: Vec<PushReminderUpsert> = {
        let state = core.triggers().state.locked();
        state
            .triggers
            .iter()
            .filter_map(|trigger| build_upsert_payload(core, trigger))
            .collect()
    };
    if payloads.is_empty() {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        for payload in payloads {
            let Ok(body) = serde_json::to_value(&payload) else {
                continue;
            };
            if let Err(error) =
                host_request(&core, Method::PUT, "/v1/triggers/reminders", Some(body)).await
            {
                eprintln!(
                    "sikemux core: startup push reminder {} mirror deferred: {error}",
                    payload.trigger_id
                );
                break;
            }
        }
    });
}
