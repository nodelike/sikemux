//! Non-blocking mirror of user-facing timed triggers to `server/api` push reminders
//! (`/v1/triggers/reminders`) and immediate host acks on local firing to prevent double pushes.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use reqwest::{Method, StatusCode};
use sikemux_accounts::triggers::{PushReminderAck, PushReminderAckResult, PushReminderUpsert};
use sikemux_accounts::ServerId;
use sikemux_process::files::real_path;
use sikemux_process::sync::Locked;
use sikemux_view::chat::TriggerWhen;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::server::account::api::{as_host_on, host_request_on, host_send_any_on, Upload};
use crate::server::parts::Parts;
use crate::server::pii_scrub::scrub_pii;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::Core;
use super::{cloud, Trigger};

const MAX_REMINDER_TITLE_CHARS: usize = 120;
/// Only hourly-or-slower `Every` schedules auto-rearm on the server while the host sleeps;
/// faster intervals mirror only the next single due slot so sleeping hosts never spam phones.
const MIN_SERVER_REARM_EVERY_SECS: u64 = 3600;
const FALLBACK_TITLE: &str = "Reminder";
const STATIC_REMINDER_BODY: &str = "Scheduled reminder on your host is due";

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

fn scope_org_id(core: &Core, scope_id: &str) -> Option<String> {
    let trimmed = scope_id.trim();
    if let Some(rest) = trimmed
        .strip_prefix("project:")
        .or_else(|| trimmed.strip_prefix("orgproj:"))
    {
        let (org_id, project_id) = rest.rsplit_once(':')?;
        if !org_id.is_empty() && !project_id.is_empty() {
            return Some(org_id.to_owned());
        }
        return None;
    }
    if let Some(org_id) = trimmed.strip_prefix("org:") {
        if !org_id.is_empty() {
            return Some(org_id.to_owned());
        }
        return None;
    }
    if let Some(space_id) = trimmed.strip_prefix("space:") {
        return core
            .workspaces()
            .space_info(space_id)
            .and_then(|space| space.org_id)
            .map(|org| org.trim().to_owned())
            .filter(|org| !org.is_empty());
    }
    None
}

fn folder_org_id(core: &Core, folder: &Path) -> Option<String> {
    let canonical = real_path(folder).unwrap_or_else(|_| folder.to_path_buf());
    let resolved = core.workspaces().project_of(&canonical);
    let canonical_str = canonical.to_string_lossy();
    let raw_str = folder.to_string_lossy();
    (!resolved.is_empty())
        .then(|| crate::server::shares::boundary_org_id(core, &resolved))
        .flatten()
        .or_else(|| crate::server::shares::boundary_org_id(core, &canonical_str))
        .or_else(|| crate::server::shares::boundary_org_id(core, &raw_str))
}

fn trigger_org_id(core: &Core, trigger: &Trigger) -> Option<String> {
    if let Some(scope_id) = trigger.scope_id.as_deref() {
        if let Some(org_id) = scope_org_id(core, scope_id) {
            return Some(org_id);
        }
    }
    if let Some(folder) = trigger.project_folder() {
        if let Some(org_id) = folder_org_id(core, Path::new(folder)) {
            return Some(org_id);
        }
    }
    if let Some(paused) = trigger.paused.as_ref() {
        if let Some(org_id) = folder_org_id(core, &paused.project) {
            return Some(org_id);
        }
    }
    if !trigger.agent_id.is_empty() {
        if let Some(agent) = core.workspaces().agent(&trigger.agent_id) {
            if let Some(project) = core
                .workspaces()
                .projects()
                .into_iter()
                .find(|project| project.id == agent.project)
            {
                if let Some(link) = project.org_project {
                    let org = link.org_id.trim();
                    if !org.is_empty() {
                        return Some(org.to_owned());
                    }
                }
            }
        }
        if let Some(org_id) =
            crate::server::shares::caller_boundary_org(core, Some(&trigger.agent_id), "")
        {
            return Some(org_id);
        }
    }
    None
}

/// Resolves the signed-in server owning `trigger`. Org-scoped triggers fail closed (`None`)
/// when their owning org server is missing or signed out — never falling back across servers.
pub(super) fn resolve_server(
    core: &Core,
    trigger: &Trigger,
    explicit_org_id: Option<&str>,
) -> Option<Arc<ServerContext>> {
    let org_id = explicit_org_id
        .map(str::trim)
        .filter(|org| !org.is_empty())
        .map(str::to_owned)
        .or_else(|| trigger_org_id(core, trigger));
    if let Some(org) = org_id {
        let (server, _) = core.servers().for_org_str(&org)?;
        return server.remote.signed_in_api().is_some().then_some(server);
    }
    core.servers()
        .list()
        .into_iter()
        .find(|server| server.remote.signed_in_api().is_some())
}

/// Builds a `PushReminderUpsert` payload for a live user-facing timed trigger.
/// Never sends raw `trigger.prompt` in plaintext; only a scrubbed title and a generic static body.
pub(super) fn build_upsert_payload(
    server: &ServerContext,
    trigger: &Trigger,
) -> Option<PushReminderUpsert> {
    if !is_candidate(trigger) || trigger.stopped.is_some() {
        return None;
    }
    let fire_at_ms = trigger.next_at?;
    let fire_at = format_rfc3339_ms(fire_at_ms)?;
    let host_id = server.remote.core_id()?;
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
        body: STATIC_REMINDER_BODY.to_owned(),
        fire_at,
        cron_expr: cron_expr(&trigger.when),
        timezone: Some(timezone),
        dedup_key: Some(dedup_key(&host_id, &id, fire_at_ms)),
    })
}

/// Builds a `PushReminderAck` payload when this host fires a timed trigger locally.
pub(super) fn build_ack_payload(
    server: &ServerContext,
    trigger: &Trigger,
    due_at_ms: u64,
    next_fire_ms: Option<u64>,
) -> Option<(String, PushReminderAck)> {
    if !is_candidate(trigger) {
        return None;
    }
    let host_id = server.remote.core_id()?;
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

/// Returns whether a non-2xx HTTP status should stop syncing remaining items for this server.
/// Per-item validation/conflict rejections (400/409/422) log and continue; 404 (unsupported),
/// auth (401/403), throttling (429), and 5xx abort the server batch.
pub(super) fn should_abort_batch_sync(status: StatusCode) -> bool {
    if status.is_success() {
        return false;
    }
    !matches!(
        status,
        StatusCode::BAD_REQUEST | StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY
    )
}

/// Non-blocking best-effort PUT to `/v1/triggers/reminders`. Strict no-op when signed out.
pub(super) fn sync_upsert_async(core: &Arc<Core>, trigger: &Trigger) {
    let Some(server) = resolve_server(core, trigger, None) else {
        return;
    };
    let Some(payload) = build_upsert_payload(&server, trigger) else {
        return;
    };
    let Ok(body) = serde_json::to_value(&payload) else {
        return;
    };
    let trigger_id = payload.trigger_id;
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        if let Err(error) = host_request_on(
            &core,
            &server,
            Method::PUT,
            "/v1/triggers/reminders",
            Some(body),
        )
        .await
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
    let Some(server) = resolve_server(core, trigger, None) else {
        return;
    };
    let Some((id, payload)) = build_ack_payload(&server, trigger, due_at_ms, next_fire_ms) else {
        return;
    };
    let Ok(body) = serde_json::to_value(&payload) else {
        return;
    };
    let fallback_upsert = next_fire_ms.and_then(|next| {
        let mut next_trigger = trigger.clone();
        next_trigger.next_at = Some(next);
        let upsert = build_upsert_payload(&server, &next_trigger)?;
        serde_json::to_value(&upsert).ok()
    });
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let path = format!("/v1/triggers/reminders/{id}/ack");
        match as_host_on::<PushReminderAckResult>(&core, &server, Method::POST, &path, Some(body))
            .await
        {
            Ok(result) => {
                if !result.acked {
                    if let Some(upsert_body) = fallback_upsert {
                        if let Err(error) = host_request_on(
                            &core,
                            &server,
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
    sync_cancel_for_org_async(core, trigger, None);
}

/// Cancels a mirrored reminder on the owning server, optionally pinned to an explicit org ID
/// (used when purging revoked org projects whose local workspace link may already be cleared).
pub(super) fn sync_cancel_for_org_async(
    core: &Core,
    trigger: &Trigger,
    explicit_org_id: Option<&str>,
) {
    if !is_candidate(trigger) {
        return;
    }
    let Some(server) = resolve_server(core, trigger, explicit_org_id) else {
        return;
    };
    let Some(core) = core.arc() else {
        return;
    };
    let id = trigger_id(trigger);
    sikemux_base::runtime::spawn_task(async move {
        let path = format!("/v1/triggers/reminders/{id}");
        if let Err(error) = host_request_on(&core, &server, Method::DELETE, &path, None).await {
            eprintln!("sikemux core: push reminder {id} cancel deferred: {error}");
        }
    });
}

/// Non-blocking startup sync so active timed triggers persisted before restart are mirrored.
pub(crate) fn sync_all_active_async(core: &Arc<Core>) {
    sync_all_active_for_server_async(core, None);
}

/// Mirrors active timed triggers belonging to `target_server` (or all signed-in servers when `None`).
pub(crate) fn sync_all_active_for_server_async(core: &Arc<Core>, target_server: Option<&ServerId>) {
    let active_triggers: Vec<Trigger> = {
        let state = core.triggers().state.locked();
        state.triggers.clone()
    };
    if active_triggers.is_empty() {
        return;
    }

    let mut per_server: BTreeMap<ServerId, (Arc<ServerContext>, Vec<PushReminderUpsert>)> =
        BTreeMap::new();
    for trigger in &active_triggers {
        let Some(server) = resolve_server(core, trigger, None) else {
            continue;
        };
        if let Some(only) = target_server {
            if server.server_id != *only {
                continue;
            }
        }
        let Some(payload) = build_upsert_payload(&server, trigger) else {
            continue;
        };
        per_server
            .entry(server.server_id.clone())
            .or_insert_with(|| (server, Vec::new()))
            .1
            .push(payload);
    }

    if per_server.is_empty() {
        return;
    }

    let batches: Vec<(Arc<ServerContext>, Vec<PushReminderUpsert>)> =
        per_server.into_values().collect();
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        for (server, payloads) in batches {
            for payload in payloads {
                let Ok(bytes) = serde_json::to_vec(&payload) else {
                    continue;
                };
                let upload = Upload {
                    bytes,
                    content_type: "application/json".into(),
                    headers: Vec::new(),
                };
                match host_send_any_on(&server, Method::PUT, "/v1/triggers/reminders", Some(upload))
                    .await
                {
                    Ok(response) => {
                        let status = response.status();
                        if status.is_success() {
                            if server.account.pending_approval_reason().is_some() {
                                server.account.clear_pending_approval();
                                crate::server::account::show_on(&core, &server).await;
                            }
                            continue;
                        }
                        let said = response.text().await.unwrap_or_default();
                        if let Some(reason) =
                            crate::accounts::auth_config::device_pending_approval_reason(
                                status.as_u16(),
                                &said,
                            )
                        {
                            server.account.set_pending_approval(Some(reason));
                            crate::server::account::show_on(&core, &server).await;
                            break;
                        }
                        eprintln!(
                            "sikemux core: startup push reminder {} mirror deferred on {} ({status}): {}",
                            payload.trigger_id,
                            server.server_id,
                            said.trim()
                        );
                        if should_abort_batch_sync(status) {
                            break;
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "sikemux core: startup push reminder {} mirror deferred on {}: {error}",
                            payload.trigger_id, server.server_id
                        );
                        break;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::registry::ServerEntry;
    use crate::server::workspace::{self, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::workspace::SpaceInfo;

    fn sample_trigger(
        title: &str,
        prompt: &str,
        board: Option<String>,
        scope_id: Option<String>,
    ) -> Trigger {
        Trigger {
            id: 7,
            agent_id: String::new(),
            board,
            work_project: None,
            work_id: None,
            title: title.to_owned(),
            prompt: prompt.to_owned(),
            when: TriggerWhen::Every { seconds: 3600 },
            next_at: Some(1_760_000_000_000),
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
            set: None,
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: Some("UTC".into()),
            cloud_id: Some("trg_test123456".into()),
            scope_id,
            wait_chaser: false,
            remaining_fires: None,
        }
    }

    fn sign_in_test_server(server: &ServerContext, origin: &str, seed: u8) -> String {
        let key = iroh::SecretKey::from_bytes(&[seed; 32]);
        server.remote.stand_in(key, Some("user_test"), Vec::new());
        server.remote.set_accounts_api(origin);
        server.remote.core_id().expect("core id")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn upsert_payload_never_ships_prompt_and_scrubs_title() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let primary = core.servers().primary();
        let host_id = sign_in_test_server(&primary, "https://api.sikemux.test", 1);

        let trigger = sample_trigger(
            "Email alice@example.com with whsec_abcdef1234567890",
            "Run DB_PASSWORD=\"super_secret_prod_pw\" against customer list bob@secret.org",
            None,
            None,
        );
        let payload = build_upsert_payload(&primary, &trigger).expect("payload");

        assert_eq!(payload.body, STATIC_REMINDER_BODY);
        assert!(!payload.body.contains("super_secret_prod_pw"));
        assert!(!payload.body.contains("bob@secret.org"));
        assert!(!payload.title.contains("alice@example.com"));
        assert!(!payload.title.contains("whsec_abcdef1234567890"));
        assert!(payload.title.contains("<email>"));
        assert!(payload.title.contains("<token>"));
        assert_eq!(payload.host_id.as_deref(), Some(host_id.as_str()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resolve_server_routes_org_triggers_strictly_without_cloud_leak() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let ee_proj = dir.path().join("ee-repo");
        let solo_proj = dir.path().join("solo-repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&ee_proj).unwrap();
        std::fs::create_dir_all(&solo_proj).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let cloud = core.servers().primary();
        let ee_entry =
            ServerEntry::from_origin("https://sikemux.fernhill.example", None, None, false)
                .unwrap();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_org = ee.canonical_org_id("org_fernhill");

        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "sp-ee".into(),
                    name: "Fernhill".into(),
                    icon: "building".into(),
                    browser_profile: None,
                    org_id: Some(ee_org.clone()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let ee_info = workspace::add_project(&core, AddProjectParams::at(ee_proj.clone()))
            .await
            .unwrap();
        workspace::update_project(
            &core,
            UpdateProjectParams::space(ee_info.id, Some("sp-ee".into())),
        )
        .unwrap();
        let _solo_info = workspace::add_project(&core, AddProjectParams::at(solo_proj.clone()))
            .await
            .unwrap();

        // Cloud signed in, EE signed out: EE org trigger MUST NOT leak to Cloud!
        let _cloud_key = sign_in_test_server(&cloud, "https://api.sikemux.com", 2);

        let ee_project_trigger = sample_trigger(
            "EE deploy check",
            "Secret prompt",
            Some(ee_proj.to_string_lossy().into_owned()),
            Some("personal:cloud_user".into()),
        );
        let ee_scope_trigger = sample_trigger(
            "EE scoped check",
            "Secret prompt",
            None,
            Some(format!("project:{ee_org}:op_1")),
        );
        let personal_trigger = sample_trigger(
            "Personal check",
            "Secret prompt",
            Some(solo_proj.to_string_lossy().into_owned()),
            None,
        );

        assert!(resolve_server(&core, &ee_project_trigger, None).is_none());
        assert!(resolve_server(&core, &ee_scope_trigger, None).is_none());
        assert_eq!(
            resolve_server(&core, &personal_trigger, None)
                .unwrap()
                .server_id,
            cloud.server_id
        );

        // Once EE is signed in, EE triggers route strictly to EE with EE's core_id.
        let ee_key = sign_in_test_server(&ee, "https://sikemux.fernhill.example", 3);
        let resolved_proj = resolve_server(&core, &ee_project_trigger, None).unwrap();
        assert_eq!(resolved_proj.server_id, ee.server_id);
        let payload = build_upsert_payload(&resolved_proj, &ee_project_trigger).unwrap();
        assert_eq!(payload.host_id.as_deref(), Some(ee_key.as_str()));

        let resolved_scope = resolve_server(&core, &ee_scope_trigger, None).unwrap();
        assert_eq!(resolved_scope.server_id, ee.server_id);

        // Explicit org ID override (used during org project revocation purge) still routes to EE.
        assert_eq!(
            resolve_server(&core, &personal_trigger, Some(&ee_org))
                .unwrap()
                .server_id,
            ee.server_id
        );
    }

    #[test]
    fn batch_sync_continues_on_per_item_400_and_409_and_aborts_on_server_errors() {
        assert!(!should_abort_batch_sync(StatusCode::OK));
        assert!(!should_abort_batch_sync(StatusCode::CREATED));
        assert!(!should_abort_batch_sync(StatusCode::BAD_REQUEST));
        assert!(!should_abort_batch_sync(StatusCode::CONFLICT));
        assert!(!should_abort_batch_sync(StatusCode::UNPROCESSABLE_ENTITY));

        assert!(should_abort_batch_sync(StatusCode::NOT_FOUND));
        assert!(should_abort_batch_sync(StatusCode::UNAUTHORIZED));
        assert!(should_abort_batch_sync(StatusCode::FORBIDDEN));
        assert!(should_abort_batch_sync(StatusCode::TOO_MANY_REQUESTS));
        assert!(should_abort_batch_sync(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(should_abort_batch_sync(StatusCode::SERVICE_UNAVAILABLE));
    }
}
