//! Microsoft Graph Calendar REST API v1.0 backend (`m365.calendar.events`, `m365.calendar.create`).

use std::sync::Arc;

use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::cli::protocol::HarnessRequest;
use crate::server::changed::ChangedCore;
use crate::server::egress_proxy;
use crate::server::mail::mime::extract_email_address;
use crate::server::mail::outlook::{
    encode_graph_id_segment, escape_odata_string, validate_graph_id,
};
use crate::server::mail::sanitize::{
    sanitize_html_to_text, sanitize_plain_text, strip_invisible_unicode,
};
use crate::server::parts::Parts;
use crate::server::{Core, What};
use sikemux_repo::server::repo_state::RepoParts;

use super::auth::{
    force_refresh_token, is_unauthorized, resolve_account, resolve_bearer_token, M365Service,
    M365SpaceScope,
};
use super::{
    check_graph_egress, check_m365_space_boundary, mark_m365_read_taint, required_str_param,
    str_param, string_list_param, wrap_untrusted_m365,
};

const GRAPH_CALENDAR_BASE: &str = "https://graph.microsoft.com/v1.0/me";
const MAX_DATETIME_LEN: usize = 64;

#[derive(Deserialize)]
struct EventsResponse {
    #[serde(default)]
    value: Vec<RawEvent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEvent {
    id: String,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    start: Option<RawDateTime>,
    #[serde(default)]
    end: Option<RawDateTime>,
    #[serde(default)]
    is_all_day: Option<bool>,
    #[serde(default)]
    is_cancelled: Option<bool>,
    #[serde(default)]
    location: Option<RawLocation>,
    #[serde(default)]
    organizer: Option<RawAttendee>,
    #[serde(default)]
    attendees: Vec<RawAttendee>,
    #[serde(default)]
    body_preview: Option<String>,
    #[serde(default)]
    body: Option<RawBody>,
    #[serde(default)]
    online_meeting_url: Option<String>,
    #[serde(default)]
    web_link: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDateTime {
    #[serde(default)]
    date_time: String,
    #[serde(default)]
    time_zone: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLocation {
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAttendee {
    #[serde(default)]
    email_address: Option<RawEmailAddress>,
    #[serde(default)]
    status: Option<RawResponseStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEmailAddress {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawResponseStatus {
    #[serde(default)]
    response: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBody {
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    content: String,
}

pub(crate) fn validate_iso_datetime(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DATETIME_LEN {
        return Err(format!(
            "{label} must be an ISO-8601 date/time string (1..={MAX_DATETIME_LEN} chars)"
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | 't' | 'Z' | 'z' | '+' | '.'))
    {
        return Err(format!("{label} contains invalid ISO-8601 characters"));
    }
    Ok(trimmed.to_owned())
}

pub(crate) async fn tool_events(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let account = resolve_account(
        core,
        M365Service::Calendar,
        str_param(&request.params, "account"),
    )?;
    let calendar_id = str_param(&request.params, "calendarId")
        .map(|id| validate_graph_id(id, "calendarId"))
        .transpose()?;
    let start_dt = str_param(&request.params, "startDateTime")
        .or_else(|| str_param(&request.params, "start"))
        .map(|v| validate_iso_datetime(v, "start"))
        .transpose()?;
    let end_dt = str_param(&request.params, "endDateTime")
        .or_else(|| str_param(&request.params, "end"))
        .map(|v| validate_iso_datetime(v, "end"))
        .transpose()?;
    if start_dt.is_some() != end_dt.is_some() {
        return Err(
            "provide both `start` and `end` (or `startDateTime` and `endDateTime`), or neither"
                .to_owned(),
        );
    }
    let query_filter = str_param(&request.params, "query");
    let limit = request
        .params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 50) as usize;

    let token = resolve_bearer_token(core, &account).await?;
    let raw_events = match fetch_events(
        core.m365().http(),
        &token,
        calendar_id.as_deref(),
        start_dt.as_deref(),
        end_dt.as_deref(),
        query_filter,
        limit,
    )
    .await
    {
        Ok(events) => events,
        Err(err) if is_unauthorized(&err) => {
            if let Some(refreshed) = force_refresh_token(core, &account, &token).await {
                fetch_events(
                    core.m365().http(),
                    &refreshed,
                    calendar_id.as_deref(),
                    start_dt.as_deref(),
                    end_dt.as_deref(),
                    query_filter,
                    limit,
                )
                .await?
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };

    let events: Vec<Value> = raw_events
        .into_iter()
        .map(|ev| format_event(&account.alias, ev))
        .collect();

    mark_m365_read_taint(
        core,
        request.agent_id.as_deref(),
        &account,
        "m365.calendar.events",
    );

    Ok(json!({
        "account": account.alias,
        "count": events.len(),
        "events": events,
    }))
}

struct ValidatedCalendarEvent {
    calendar_id: Option<String>,
    payload: Value,
}

fn validate_and_build_event(params: &Value) -> Result<ValidatedCalendarEvent, String> {
    let calendar_id = str_param(params, "calendarId")
        .map(|id| validate_graph_id(id, "calendarId"))
        .transpose()?;
    let subject = strip_invisible_unicode(required_str_param(params, "subject")?);
    if subject.contains(['\r', '\n', '\0']) {
        return Err("subject must not contain control characters".to_owned());
    }
    egress_proxy::scan_text_for_secrets(&subject, "subject")?;

    let start = validate_iso_datetime(required_str_param(params, "start")?, "start")?;
    let end = validate_iso_datetime(required_str_param(params, "end")?, "end")?;
    let time_zone = str_param(params, "timeZone").unwrap_or("UTC");
    if time_zone.len() > 64 || time_zone.chars().any(char::is_control) {
        return Err("invalid timeZone".to_owned());
    }
    let location = str_param(params, "location").map(strip_invisible_unicode);
    if let Some(loc) = location.as_deref() {
        egress_proxy::scan_text_for_secrets(loc, "location")?;
    }
    let body = str_param(params, "body");
    if let Some(text) = body {
        egress_proxy::scan_text_for_secrets(text, "body")?;
    }
    let is_online = params
        .get("isOnlineMeeting")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let attendee_emails = string_list_param(params, "attendees")?;

    let mut attendees = Vec::with_capacity(attendee_emails.len());
    for raw in &attendee_emails {
        if raw.contains(['\r', '\n', '\0']) {
            return Err("attendee address contains control characters".to_owned());
        }
        let addr = extract_email_address(raw)
            .filter(|a| a.contains('@'))
            .ok_or_else(|| format!("invalid attendee email address `{raw}`"))?;
        attendees.push(json!({
            "emailAddress": { "address": addr },
            "type": "required",
        }));
    }

    let mut payload = serde_json::Map::new();
    payload.insert("subject".into(), json!(subject));
    payload.insert(
        "start".into(),
        json!({ "dateTime": start, "timeZone": time_zone }),
    );
    payload.insert(
        "end".into(),
        json!({ "dateTime": end, "timeZone": time_zone }),
    );
    if let Some(loc) = location.filter(|s| !s.is_empty()) {
        payload.insert("location".into(), json!({ "displayName": loc }));
    }
    if let Some(text) = body {
        payload.insert(
            "body".into(),
            json!({ "contentType": "Text", "content": text }),
        );
    }
    if !attendees.is_empty() {
        payload.insert("attendees".into(), Value::Array(attendees));
    }
    if is_online {
        payload.insert("isOnlineMeeting".into(), Value::Bool(true));
    }
    Ok(ValidatedCalendarEvent {
        calendar_id,
        payload: Value::Object(payload),
    })
}

/// Validates egress taint, Space boundaries, secrets, OutboundBudget, and ALWAYS holds
/// `microsoft_calendar_create` behind non-bypassable person confirmation (even in YOLO mode)
/// because Exchange immediately emails external invites to attendees.
pub(crate) async fn tool_create(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent_id = crate::server::caller::agent_of(request, "microsoft_calendar_create")?;
    let account = resolve_account(
        core,
        M365Service::Calendar,
        str_param(&request.params, "account"),
    )?;

    // 1. Lethal-Trifecta egress taint gate & Home/Org Space boundary guard.
    core.space().taint().check_egress(
        &agent_id,
        &format!("microsoft_calendar_create ({})", account.alias),
    )?;
    check_m365_space_boundary(core, Some(&agent_id), &account)?;

    // 2. Validate payload and scan subject/location/body for credential sentinels & secrets.
    let _validated = validate_and_build_event(&request.params)?;

    // 3. OutboundBudget rate/digest check.
    let caller = crate::server::plugins::caller_of(core, request);
    let candidate = crate::server::outbound_budget::classify_tool_call(
        core,
        "microsoft_calendar_create",
        &request.params,
        &agent_id,
        &request.project,
    );
    if let Some(cand) = &candidate {
        match core
            .attention()
            .check_outbound(cand, sikemux_process::clock::epoch_ms())
        {
            sikemux_repo::server::attention::OutboundDecision::Reject {
                reason,
                retry_after_secs,
            } => {
                core.attention().note_outbound_rejected();
                return Err(format!(
                    "{reason}. Retry after {retry_after_secs}s or ask the person to adjust OutboundBudget."
                ));
            }
            sikemux_repo::server::attention::OutboundDecision::Bundle { release_at, reason } => {
                let bundle =
                    core.attention()
                        .queue_bundle(sikemux_repo::server::attention::StoredBundle {
                            shown: sikemux_view::attention::BundledOutbound {
                                id: uuid::Uuid::new_v4().simple().to_string(),
                                plugin: cand.plugin.clone(),
                                tool: cand.tool.clone(),
                                scope: cand.scope,
                                target: cand.target.clone(),
                                summary: cand.summary.clone(),
                                agent_id: cand.agent_id.clone(),
                                project: cand.project.clone(),
                                at: sikemux_process::clock::epoch_ms(),
                                release_at,
                            },
                            arguments: request.params.clone(),
                            caller_agent: caller.agent.clone(),
                        });
                crate::server::attention_calls::schedule_bundle_flush(core, release_at);
                core.changed(What::View);
                return Ok(json!({
                    "bundled": true,
                    "bundleId": bundle.id,
                    "releaseAt": bundle.release_at,
                    "note": format!("{reason}. Queued in digest bundle until released."),
                }));
            }
            sikemux_repo::server::attention::OutboundDecision::Allow
            | sikemux_repo::server::attention::OutboundDecision::Hold { .. } => {}
        }
    }

    // 4. Non-bypassable person confirmation (even in YOLO mode).
    let mut normalized_args = request.params.clone();
    if let Some(map) = normalized_args.as_object_mut() {
        map.insert("account".to_owned(), Value::String(account.id.clone()));
    }
    let space_badge = match &account.space_scope {
        M365SpaceScope::Home => "Home".to_owned(),
        M365SpaceScope::Org { org_id } => format!("Org:{org_id}"),
    };
    crate::server::approvals::propose_microsoft_calendar_create(
        core,
        request,
        &account.alias,
        &space_badge,
        normalized_args,
        caller,
        candidate.as_ref(),
    )
}

/// Executes a `microsoft_calendar_create` call strictly after the person clicks **Create event**
/// on the approval card.
pub(crate) async fn execute_approved_create(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    arguments: &Value,
) -> Result<Value, String> {
    if let Some(aid) = agent_id {
        core.space().taint().check_external_chat_tool_with_access(
            aid,
            "",
            "microsoft.calendar.create",
            arguments,
            crate::server::space::taint::ExternalChatToolAccess::default(),
        )?;
    }
    check_graph_egress(core, agent_id, &hyper::Method::POST, "/v1.0/me/events")?;

    let account = resolve_account(core, M365Service::Calendar, str_param(arguments, "account"))?;
    check_m365_space_boundary(core, agent_id, &account)?;
    if let Some(aid) = agent_id {
        core.space().taint().check_egress(
            aid,
            &format!("microsoft_calendar_create ({})", account.alias),
        )?;
    }

    let validated = validate_and_build_event(arguments)?;
    let token = resolve_bearer_token(core, &account).await?;
    let created = match post_event(
        core.m365().http(),
        &token,
        validated.calendar_id.as_deref(),
        &validated.payload,
    )
    .await
    {
        Ok(val) => val,
        Err(err) if is_unauthorized(&err) => {
            if let Some(refreshed) = force_refresh_token(core, &account, &token).await {
                post_event(
                    core.m365().http(),
                    &refreshed,
                    validated.calendar_id.as_deref(),
                    &validated.payload,
                )
                .await?
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };

    Ok(json!({
        "account": account.alias,
        "id": created.get("id").and_then(Value::as_str).unwrap_or_default(),
        "subject": created.get("subject").and_then(Value::as_str).unwrap_or_default(),
        "webLink": created.get("webLink").and_then(Value::as_str),
        "onlineMeetingUrl": created.get("onlineMeetingUrl").and_then(Value::as_str),
    }))
}

async fn fetch_events(
    client: &reqwest::Client,
    token: &str,
    calendar_id: Option<&str>,
    start_dt: Option<&str>,
    end_dt: Option<&str>,
    query_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<RawEvent>, String> {
    let top = limit.clamp(1, 50).to_string();
    let select = "id,subject,start,end,isAllDay,isCancelled,location,organizer,attendees,bodyPreview,body,onlineMeetingUrl,webLink";
    let base = match calendar_id {
        Some(cid) => format!(
            "{GRAPH_CALENDAR_BASE}/calendars/{}",
            encode_graph_id_segment(cid)
        ),
        None => GRAPH_CALENDAR_BASE.to_owned(),
    };
    let (url, mut query_pairs): (String, Vec<(&str, String)>) = match (start_dt, end_dt) {
        (Some(start), Some(end)) => (
            format!("{base}/calendarView"),
            vec![
                ("startDateTime", start.to_owned()),
                ("endDateTime", end.to_owned()),
                ("$top", top),
                ("$select", select.to_owned()),
                ("$orderby", "start/dateTime asc".to_owned()),
            ],
        ),
        _ => (
            format!("{base}/events"),
            vec![
                ("$top", top),
                ("$select", select.to_owned()),
                ("$orderby", "start/dateTime desc".to_owned()),
            ],
        ),
    };
    if let Some(q) = query_filter.map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_odata_string(&q.chars().take(128).collect::<String>());
        query_pairs.push(("$filter", format!("contains(subject,'{escaped}')")));
    }

    let resp = client
        .get(&url)
        .bearer_auth(token)
        .header("Accept", "application/json")
        .query(&query_pairs)
        .send()
        .await
        .map_err(|error| format!("Microsoft Graph calendar events request failed: {error}"))?;
    let resp = check_status(resp, "Microsoft Graph calendar events").await?;
    let text = resp
        .text()
        .await
        .map_err(|error| format!("failed to read Microsoft Graph calendar response: {error}"))?;
    let parsed: EventsResponse = sikemux_base::json::from_str(&text)
        .map_err(|error| format!("failed to parse Microsoft Graph calendar JSON: {error}"))?;
    Ok(parsed.value)
}

async fn post_event(
    client: &reqwest::Client,
    token: &str,
    calendar_id: Option<&str>,
    payload: &Value,
) -> Result<Value, String> {
    let url = match calendar_id {
        Some(cid) => format!(
            "{GRAPH_CALENDAR_BASE}/calendars/{}/events",
            encode_graph_id_segment(cid)
        ),
        None => format!("{GRAPH_CALENDAR_BASE}/events"),
    };
    let resp = client
        .post(&url)
        .bearer_auth(token)
        .header("Accept", "application/json")
        .json(payload)
        .send()
        .await
        .map_err(|error| format!("Microsoft Graph create event request failed: {error}"))?;
    let resp = check_status(resp, "Microsoft Graph create event").await?;
    let text = resp.text().await.map_err(|error| {
        format!("failed to read Microsoft Graph create event response: {error}")
    })?;
    sikemux_base::json::from_str(&text)
        .map_err(|error| format!("failed to parse Microsoft Graph create event JSON: {error}"))
}

fn format_event(account_alias: &str, ev: RawEvent) -> Value {
    let subject = strip_invisible_unicode(ev.subject.as_deref().unwrap_or_default());
    let location = ev
        .location
        .and_then(|l| l.display_name)
        .map(|s| strip_invisible_unicode(&s))
        .filter(|s| !s.is_empty());
    let body_text = match ev.body {
        Some(body) if body.content_type.eq_ignore_ascii_case("html") => {
            sanitize_html_to_text(&body.content)
        }
        Some(body) => sanitize_plain_text(&body.content),
        None => sanitize_plain_text(ev.body_preview.as_deref().unwrap_or_default()),
    };
    let organizer_line = ev.organizer.and_then(|o| o.email_address).map(|e| {
        let name = e
            .name
            .map(|n| strip_invisible_unicode(&n))
            .unwrap_or_default();
        let addr = e
            .address
            .map(|a| strip_invisible_unicode(&a))
            .unwrap_or_default();
        if name.is_empty() {
            addr
        } else if addr.is_empty() {
            name
        } else {
            format!("{name} <{addr}>")
        }
    });
    let attendee_lines: Vec<String> = ev
        .attendees
        .into_iter()
        .filter_map(|a| {
            let email = a.email_address?;
            let name = email
                .name
                .map(|n| strip_invisible_unicode(&n))
                .unwrap_or_default();
            let addr = email
                .address
                .map(|addr| strip_invisible_unicode(&addr))
                .unwrap_or_default();
            let status = a
                .status
                .and_then(|s| s.response)
                .map(|r| strip_invisible_unicode(&r))
                .unwrap_or_default();
            let who = if name.is_empty() {
                addr
            } else if addr.is_empty() {
                name
            } else {
                format!("{name} <{addr}>")
            };
            if who.is_empty() {
                return None;
            }
            if status.is_empty() {
                Some(who)
            } else {
                Some(format!("{who} ({status})"))
            }
        })
        .collect();

    let mut content_lines = Vec::new();
    if !subject.is_empty() {
        content_lines.push(format!("Subject: {subject}"));
    }
    if let Some(loc) = location {
        content_lines.push(format!("Location: {loc}"));
    }
    if let Some(org) = organizer_line.filter(|s| !s.is_empty()) {
        content_lines.push(format!("Organizer: {org}"));
    }
    if !attendee_lines.is_empty() {
        content_lines.push(format!("Attendees: {}", attendee_lines.join(", ")));
    }
    if let Some(url) = ev
        .online_meeting_url
        .as_deref()
        .map(strip_invisible_unicode)
        .filter(|s| !s.is_empty())
    {
        content_lines.push(format!("Online meeting: {url}"));
    }
    if let Some(link) = ev
        .web_link
        .as_deref()
        .map(strip_invisible_unicode)
        .filter(|s| !s.is_empty())
    {
        content_lines.push(format!("Web link: {link}"));
    }
    if !body_text.is_empty() {
        content_lines.push(String::new());
        content_lines.push(body_text);
    }

    let envelope = wrap_untrusted_m365(
        "calendar_event",
        account_alias,
        &ev.id,
        &content_lines.join("\n"),
    );
    json!({
        "id": ev.id,
        "start": ev.start.map(|d| json!({ "dateTime": d.date_time, "timeZone": d.time_zone })),
        "end": ev.end.map(|d| json!({ "dateTime": d.date_time, "timeZone": d.time_zone })),
        "isAllDay": ev.is_all_day.unwrap_or(false),
        "isCancelled": ev.is_cancelled.unwrap_or(false),
        "envelope": envelope,
    })
}

async fn check_status(resp: reqwest::Response, label: &str) -> Result<reqwest::Response, String> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let snippet: String = body.chars().take(280).collect();
    if status == StatusCode::UNAUTHORIZED {
        return Err(format!(
            "{label} returned HTTP 401 (unauthorized): {snippet}"
        ));
    }
    Err(format!("{label} returned HTTP {status}: {snippet}"))
}
