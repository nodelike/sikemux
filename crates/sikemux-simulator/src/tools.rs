//! The agent's `sim` tool. Each agent holds one simulator and acts on it
//! in device points; a person watching the same device sees every step.

mod apps;
mod devices;
mod gestures;
mod screen;
mod typing;

use std::time::Duration;

use serde_json::{json, Value};

use super::android::is_android;
use super::{pause, SimulatorManager};
use sikemux_base::cli::protocol::{HarnessRequest, SIM_CANCEL_METHOD, SIM_OFFERED_METHOD};

#[cfg(all(test, unix))]
pub(crate) use apps::LogLevel;
#[cfg(test)]
pub(super) use apps::{cap_logs, filter_ios_logs, frontmost_bundle_id, frontmost_pid};
pub(crate) use apps::{clip, parse_android_log_meta, LogFilter};
pub(super) use apps::{
    confine_output_path, custom_url_scheme, duplicate_scheme_install_warning,
    duplicate_scheme_open_warning, inside_project, unhandled_custom_url_scheme_error,
};
use apps::{is_custom_scheme, is_jpeg_path, launch, logs};

pub(crate) use devices::Device;
use devices::{attach, attached, holder_text, near_deadline};
#[cfg(test)]
pub(super) use devices::{choose_device, newest_iphone, pick_device, queued_text, Pick};
pub(super) use devices::{in_use, list_devices};

pub(super) use gestures::edge_warning;
use gestures::{
    interactive_element_at, no_op_label_tap_note, path, popover_dismissed_note_for_tap,
    popover_retap_point, popover_was_dismissed, read_non_empty_screen, resolve_label_tap, send_tap,
    tap_target, timed, visible_center, TapIntent, POPOVER_RETAPPED_NOTE,
};
#[cfg(test)]
pub(super) use gestures::{labelled, tap_point};

pub(super) use screen::Numbering;
#[cfg(test)]
pub(super) use screen::{
    app_size, changes, element_lines, elements_from, launching, screen_from, Read,
};
use screen::{
    finish_state, read_screen, report, settle_read, settled_state, settled_state_with_read, turned,
    Report, HOME_SCREEN, SYSTEM,
};
pub(crate) use screen::{Element, Numbered};

#[cfg(test)]
pub(super) use typing::text_fields_from;
pub(super) use typing::{
    dropped_text_warning, landed, trailing_escaped_newline, type_steps, TypeStep,
};
use typing::{keyboard_gone, NOT_TYPED};

/// A cold boot can outlast one call, so it is reported as still going and finishes in the background.
const BOOT_MARGIN: Duration = Duration::from_secs(12);
/// Time kept back for reading the screen once an action is done.
const SETTLE_MARGIN: Duration = Duration::from_secs(4);
/// How often an agent waiting for a simulator looks again.
const WAIT_STEP: Duration = Duration::from_secs(2);
/// A device reports itself booted a little before its screen can be read; this waits up to 30 s.
pub(crate) const SCREEN_READY_READS: usize = 30;
pub(crate) const SCREEN_READY_STEP: Duration = Duration::from_secs(1);
/// Enough reads for an app to finish launching, about three and a half seconds.
const SETTLE_READS: usize = 12;
/// Bounded retries for a transient empty app tree (such as a modal fade-out): ~500 ms.
const EMPTY_READS: usize = 5;
/// Bounded retries for `sim tap` by label when a screen is mid-remount (e.g. hot reload): ~2.1 s.
const LABEL_WAIT_READS: usize = 7;
/// Elements whose centre is above this are the status bar's: time, signal, battery.
const STATUS_BAR_HEIGHT: f64 = 60.0;
/// How many reads, a step apart, to wait for a launched app to come to the front: ten seconds.
const LAUNCH_READS: usize = 33;
/// A launch this recent that has not reached the front yet is still under way, and is not sent again.
const LAUNCH_IN_FLIGHT: Duration = Duration::from_secs(60);
/// How many reads, a step apart, to wait for an action to change the screen.
const CHANGE_READS: usize = 5;
/// What the helper says when a read finds no app in front.
const NO_APP_IN_FRONT: &str = "No translation object";
const NO_APP_WAIT: Duration = Duration::from_secs(30);
/// How many reads, a step apart, to wait for Home to bring the Home Screen up from an app:
/// it always does, but a busy device starts leaving the app late. Six seconds.
const HOME_READS: usize = 20;
/// How many reads, a step apart, to wait for iOS's own keyboard to leave once a
/// hardware key is pressed: six seconds.
const KEYBOARD_READS: usize = 20;
/// How many pictures, a step apart, to wait for a turn to come round: three seconds.
const TURN_READS: usize = 20;

/// How long to wait between two looks at a device, and wall-clock caps on waiting
/// for a change or for a continuously animating screen to settle.
#[derive(Clone, Copy)]
pub(crate) struct Steps {
    pub settle: Duration,
    pub turn: Duration,
    pub empty: Duration,
    pub change_budget: Duration,
    pub settle_budget: Duration,
}

impl Steps {
    pub const DEVICE: Self = Self {
        settle: Duration::from_millis(300),
        turn: Duration::from_millis(150),
        empty: Duration::from_millis(100),
        change_budget: Duration::from_millis(1500),
        settle_budget: Duration::from_millis(2500),
    };
    /// For a stand-in helper in tests, whose screen never moves.
    #[cfg(all(test, unix))]
    pub const STAND_IN: Self = Self {
        settle: Duration::from_millis(10),
        turn: Duration::from_millis(10),
        empty: Duration::from_millis(10),
        change_budget: Duration::from_secs(5),
        settle_budget: Duration::from_secs(5),
    };
}

/// A swipe that starts this close to an edge is sent as a system gesture, as the helper decides.
const EDGE: f64 = 10.0;
const MAX_ELEMENTS: usize = 200;
const MAX_REMOVED: usize = 50;
const MAX_TEXT: usize = 200;
const DEFAULT_LOG_LINES: usize = 200;
const MAX_LOG_LINES: usize = 500;
const IOS_LOG_CAPACITY: usize = 2000;
pub(crate) const MAX_LOG_LINE: usize = 2000;
/// Well under the 4 MB an answer may be.
pub(crate) const MAX_LOG_BYTES: usize = 256 * 1024;
/// Typed text is sent this many characters at a time, so a cancelled call stops typing soon.
const TEXT_CHUNK: usize = 40;
/// Two reads' elements this close, in points, can be the same element when nothing else tells them apart.
const SAME_PLACE: f64 = 40.0;
/// An agent cannot see the person's screen, so attaching says where the device went.
const SHOWN_ON_DESK: &str =
    "live on your desk in Sikemux, beside the person, who sees what you do and can use it too";
const TURNED_OFF: &str = "The iOS Simulator tools are turned off in Sikemux's Settings.";
/// Tells the window an agent attached a simulator, so its desk can show it.
pub const ATTACHED_EVENT: &str = "simulator-attached";
pub const DETACHED_EVENT: &str = "simulator-detached";
/// True while one of an agent's calls is driving its device, as the browser's acting highlight.
pub const ACTING_EVENT: &str = "simulator-acting";

pub fn execute(manager: &SimulatorManager, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .as_deref()
        .ok_or("simulator tools need the agent's id")?;
    if request.method == SIM_OFFERED_METHOD {
        let offered = manager.offered();
        manager.note_offered(agent_id, offered);
        return Ok(json!({ "offered": offered }));
    }
    if request.method == SIM_CANCEL_METHOD {
        manager.cancel(agent_id);
        return Ok(json!({}));
    }
    if let Some(reason) = refusal(manager.enabled(), manager.unavailable()) {
        return Err(reason);
    }
    let acting = drives(&request.method);
    if acting {
        manager.emit(ACTING_EVENT, json!({ "agentId": agent_id, "acting": true }));
    }
    let result = sikemux_base::runtime::block_on(manager.in_turn(
        agent_id,
        run(
            manager,
            agent_id,
            &request.project,
            &request.method,
            &request.params,
        ),
    ));
    if acting {
        manager.emit(
            ACTING_EVENT,
            json!({ "agentId": agent_id, "acting": false }),
        );
    }
    result
}

/// Why an agent may not use the tools now, if it may not.
pub(super) fn refusal(enabled: bool, unsupported: Option<String>) -> Option<String> {
    unsupported.or_else(|| (!enabled).then(|| TURNED_OFF.into()))
}

/// Whether a method acts on the device, rather than only reading what is there.
fn drives(method: &str) -> bool {
    !matches!(
        method,
        "sim.devices" | "sim.state" | "sim.screenshot" | "sim.logs" | "sim.detach"
    )
}

pub(super) async fn run(
    manager: &SimulatorManager,
    agent_id: &str,
    project: &str,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let number = |key: &str| params.get(key).and_then(Value::as_f64);
    let text = &text;
    let number = &number;
    let fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + '_>> =
        match method {
            "sim.devices" => Box::pin(async move {
                let devices = list_devices(manager).await?;
                let claims = manager.claims.all();
                Ok(json!({
                    "devices": devices
                        .iter()
                        .map(|device| {
                            let holder = claims.get(&device.udid);
                            let mine = holder.is_some_and(|claim| manager.is_mine(claim, agent_id));
                            let active_other = holder
                                .filter(|_| !mine)
                                .filter(|claim| !manager.is_expired_lease(claim, agent_id));
                            let mut entry = json!({
                                "udid": device.udid,
                                "name": device.name,
                                "os": device.os,
                                "booted": device.booted,
                                "platform": if is_android(&device.udid) { "android" } else { "ios" },
                                "attached": mine,
                                "inUseBy": active_other.map(holder_text),
                            });
                            if let (Some(serial), Some(map)) = (&device.serial, entry.as_object_mut()) {
                                map.insert("serial".into(), serial.clone().into());
                            }
                            entry
                        })
                        .collect::<Vec<_>>(),
                }))
            }),
            "sim.attach" => Box::pin(async move {
                let fresh = params.get("fresh").and_then(Value::as_bool) == Some(true);
                attach(manager, agent_id, project, text("device"), fresh).await
            }),
            "sim.state" => {
                Box::pin(async move { settled_state(manager, agent_id, None, Report::Full).await })
            }
            "sim.tap" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let (before, point, intent) = match text("label") {
                    Some(label) => {
                        let (before, point, element) =
                            resolve_label_tap(manager, agent_id, &device, label).await?;
                        (before, point, TapIntent::Label(label.to_owned(), element))
                    }
                    None => match params.get("index").and_then(Value::as_u64) {
                        Some(index) => {
                            let before = read_non_empty_screen(manager, &device).await?;
                            let numbered = manager.number(agent_id, &before.elements);
                            let (fallback_point, target) =
                                tap_target(&numbered, Some(index), None, None)?;
                            let element = target.ok_or("element is not on the screen now")?.clone();
                            let point = numbered
                                .iter()
                                .position(|(number, _)| *number as u64 == index)
                                .and_then(|pos| before.frames.get(pos).copied())
                                .map_or(fallback_point, |frame| visible_center(frame, before.size));
                            (before, point, TapIntent::Index(element))
                        }
                        None => {
                            let before = read_screen(manager, &device).await?;
                            let (point, _) = tap_target(&[], None, number("x"), number("y"))?;
                            let hit = interactive_element_at(&before, point).cloned();
                            (before, point, TapIntent::Point(point, hit))
                        }
                    },
                };
                let targeted_dismiss_region = intent.targets_dismiss_region();
                let duration = number("duration");
                let report = report(params)?;
                send_tap(manager, &device.udid, point, duration).await?;
                let after_first = settle_read(manager, &device, Some(&before)).await?;
                let retap = if popover_was_dismissed(&before, &after_first)
                    && !targeted_dismiss_region
                    && !near_deadline()
                {
                    popover_retap_point(&intent, &before, &after_first)
                } else {
                    None
                };
                let (mut state, note) = if let Some(retap_point) = retap {
                    send_tap(manager, &device.udid, retap_point, duration).await?;
                    let after_second = settle_read(manager, &device, Some(&after_first)).await?;
                    let (state, _) =
                        finish_state(manager, agent_id, &device, after_second, report).await?;
                    (state, Some(POPOVER_RETAPPED_NOTE.to_owned()))
                } else {
                    let (state, after) =
                        finish_state(manager, agent_id, &device, after_first, report).await?;
                    let note = popover_dismissed_note_for_tap(
                        &intent,
                        &before,
                        &after,
                        targeted_dismiss_region,
                    )
                    .map(str::to_owned)
                    .or_else(|| no_op_label_tap_note(&intent, point, &before, &after));
                    (state, note)
                };
                if let (Some(note), Some(state)) = (note, state.as_object_mut()) {
                    state.insert("note".to_owned(), note.into());
                }
                Ok(state)
            }),
            "sim.swipe" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let from = (
                    number("fromX").ok_or("fromX is required")?,
                    number("fromY").ok_or("fromY is required")?,
                );
                let to = (
                    number("toX").ok_or("toX is required")?,
                    number("toY").ok_or("toY is required")?,
                );
                let mut fields = json!({ "udid": device.udid, "x": from.0, "y": from.1, "toX": to.0, "toY": to.1 });
                if let (Some(duration), Some(fields)) = (number("duration"), fields.as_object_mut())
                {
                    fields.insert("duration".to_owned(), duration.into());
                }
                let warning = edge_warning(before.size, from);
                manager.request("swipe", fields).await?;
                let mut state =
                    settled_state(manager, agent_id, Some(before), report(params)?).await?;
                if let (Some(warning), Some(state)) = (warning, state.as_object_mut()) {
                    state.insert("warning".to_owned(), warning.into());
                }
                Ok(state)
            }),
            "sim.type" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let raw = text("text").ok_or("text is required")?;
                let submit = params.get("submit").and_then(Value::as_bool) == Some(true);
                let steps = type_steps(raw, submit);
                // The first key from a hardware keyboard sends iOS's own keyboard away, and keys
                // that arrive while it goes are lost, so a lone Shift sends it away first.
                let shift = json!({ "udid": device.udid, "key": "Shift" });
                let fields = if manager.request("key", shift).await.is_ok() {
                    keyboard_gone(manager, &device, before.clone()).await?
                } else {
                    before.clone()
                };
                for step in &steps {
                    match step {
                        TypeStep::Text(chunk) => {
                            manager
                                .request("text", json!({ "udid": device.udid, "text": chunk }))
                                .await?;
                        }
                        TypeStep::Key(key) => {
                            manager
                                .request("key", json!({ "udid": device.udid, "key": key }))
                                .await?;
                        }
                    }
                }
                let (mut state, after) = settled_state_with_read(
                    manager,
                    agent_id,
                    Some(before.clone()),
                    report(params)?,
                )
                .await?;
                let printable = raw.chars().any(|typed| !typed.is_control());
                let submitted = submit || steps.contains(&TypeStep::Key("Enter"));
                if printable && !landed(before.keyboard, &fields, &after, raw, submitted) {
                    return Err(NOT_TYPED.into());
                }
                let warning = if !submit && trailing_escaped_newline(raw) {
                    Some(
                    "text ended with literal \\n instead of a newline; pass submit: true (or a real newline) to press Return"
                        .to_owned(),
                )
                } else {
                    dropped_text_warning(&fields, &after, raw, submitted)
                };
                if let (Some(warning), Some(state)) = (warning, state.as_object_mut()) {
                    state.insert("warning".to_owned(), warning.into());
                }
                Ok(state)
            }),
            "sim.button" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let button = text("button").ok_or("button is required")?;
                manager
                    .request("button", json!({ "udid": device.udid, "button": button }))
                    .await?;
                if button == "home" && before.app != HOME_SCREEN {
                    for _ in 0..HOME_READS {
                        if near_deadline()
                            || read_screen(manager, &device).await?.app == HOME_SCREEN
                        {
                            break;
                        }
                        pause(manager.steps().settle).await?;
                    }
                }
                settled_state(manager, agent_id, Some(before), report(params)?).await
            }),
            "sim.screenshot" => Box::pin(async move {
                use base64::Engine;
                let device = attached(manager, agent_id)?;
                let save_to = match text("path") {
                    Some(given) => Some(confine_output_path(project, given)?),
                    None => None,
                };
                let full_resolution =
                    params.get("fullResolution").and_then(Value::as_bool) == Some(true);
                let (format, mime_type) = match save_to.as_deref() {
                    Some(dest) if is_jpeg_path(dest) => ("jpeg", "image/jpeg"),
                    Some(_) => ("png", "image/png"),
                    None => ("jpeg", "image/jpeg"),
                };
                let shot = manager
                .request(
                    "screenshot",
                    json!({ "udid": device.udid, "format": format, "pointSize": !full_resolution }),
                )
                .await?;
                let encoded = shot
                    .get(format)
                    .or_else(|| shot.get("jpeg"))
                    .or_else(|| shot.get("png"));
                let mut reply = json!({
                    "data": encoded,
                    "mimeType": mime_type,
                    "title": format!("{} ({})", device.name, device.os),
                    "width": shot.get("width"),
                    "height": shot.get("height"),
                });
                if let Some(dest) = save_to {
                    let b64 = encoded
                        .and_then(Value::as_str)
                        .ok_or("the simulator returned no screenshot image")?;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .map_err(|error| format!("could not decode screenshot image: {error}"))?;
                    sikemux_process::files::write_atomic(&dest, &bytes, false).map_err(
                        |error| format!("could not save screenshot to {}: {error}", dest.display()),
                    )?;
                    if let Some(map) = reply.as_object_mut() {
                        map.insert(
                            "path".to_owned(),
                            dest.to_string_lossy().into_owned().into(),
                        );
                        map.insert("bytes".to_owned(), bytes.len().into());
                    }
                }
                Ok(reply)
            }),
            "sim.launch" => Box::pin(async move { launch(manager, agent_id, params).await }),
            "sim.terminate" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let bundle = text("bundleId").ok_or("bundleId is required")?;
                manager.forget_launch(agent_id, bundle);
                manager
                    .request(
                        "terminate",
                        json!({ "udid": device.udid, "bundleId": bundle }),
                    )
                    .await?;
                settled_state(manager, agent_id, Some(before), report(params)?).await
            }),
            "sim.install" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let path = inside_project(project, text("path").ok_or("path is required")?)?;
                let (mut reply, bundle) = if !is_android(&device.udid) {
                    let (udid, app) = (device.udid.clone(), path.clone());
                    let installed = tokio::task::spawn_blocking(move || {
                        super::bundle::already_installed(&udid, &app)
                            .then(|| super::bundle::bundle_id(&app))
                            .flatten()
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(bundle) = installed {
                        (
                            json!({ "bundleId": bundle, "unchanged": "this build is already on the device" }),
                            Some(bundle),
                        )
                    } else {
                        let reply = manager
                            .request("install", json!({ "udid": device.udid, "path": path }))
                            .await?;
                        let bundle = reply
                            .get("bundleId")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        (reply, bundle)
                    }
                } else {
                    let reply = manager
                        .request("install", json!({ "udid": device.udid, "path": path }))
                        .await?;
                    (reply, None)
                };
                if let Some(bundle) = reply.get("bundleId").and_then(Value::as_str) {
                    manager.forget_launch(agent_id, bundle);
                } else {
                    manager.forget_all_launches(agent_id);
                }
                if !is_android(&device.udid) {
                    let (udid, app, bundle_id) = (
                        device.udid.clone(),
                        path.clone(),
                        bundle.unwrap_or_default(),
                    );
                    let conflicts = tokio::task::spawn_blocking(move || {
                        let custom: Vec<String> = super::bundle::bundle_schemes(&app)
                            .into_iter()
                            .filter(|scheme| is_custom_scheme(scheme))
                            .collect();
                        super::bundle::duplicate_scheme_conflicts(&udid, &bundle_id, &custom)
                    })
                    .await
                    .unwrap_or_default();
                    if let (Some(warning), Some(fields)) = (
                        duplicate_scheme_install_warning(&conflicts),
                        reply.as_object_mut(),
                    ) {
                        fields.insert("warning".to_owned(), warning.into());
                    }
                }
                Ok(reply)
            }),
            "sim.uninstall" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let bundle = text("bundleId").ok_or("bundleId is required")?;
                manager.forget_launch(agent_id, bundle);
                manager
                    .request(
                        "uninstall",
                        json!({ "udid": device.udid, "bundleId": bundle }),
                    )
                    .await?;
                Ok(json!({ "uninstalled": bundle }))
            }),
            "sim.openUrl" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let url = text("url").ok_or("url is required")?;
                let open_reply = manager
                    .request("openUrl", json!({ "udid": device.udid, "url": url }))
                    .await?;
                let (mut state, after) = settled_state_with_read(
                    manager,
                    agent_id,
                    Some(before.clone()),
                    report(params)?,
                )
                .await?;
                if !is_android(&device.udid) {
                    if let Some(scheme) = custom_url_scheme(url) {
                        let helper_claimants: Vec<String> = open_reply
                            .get("matchingBundleIds")
                            .and_then(Value::as_array)
                            .map(|list| {
                                list.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let claimants = if !helper_claimants.is_empty() {
                            Some(helper_claimants)
                        } else {
                            let (udid, scheme_owned) = (device.udid.clone(), scheme.clone());
                            tokio::task::spawn_blocking(move || {
                                super::bundle::installed_scheme_claimants(&udid, &scheme_owned)
                            })
                            .await
                            .ok()
                            .flatten()
                        };
                        if after.app == HOME_SCREEN || after.app == SYSTEM {
                            let installed = claimants.as_ref().map(|ids| !ids.is_empty());
                            if let Some(error) =
                                unhandled_custom_url_scheme_error(url, &before, &after, installed)
                            {
                                return Err(error);
                            }
                        }
                        if let Some(claimants) = claimants.filter(|ids| ids.len() > 1) {
                            let foreground_bundle = match after.bundle_id.clone() {
                                Some(id) => Some(id),
                                None => match after.pid {
                                    Some(pid) => tokio::task::spawn_blocking(move || {
                                        super::bundle::bundle_id_for_pid(pid)
                                    })
                                    .await
                                    .ok()
                                    .flatten(),
                                    None => None,
                                },
                            };
                            if let (Some(warning), Some(fields)) = (
                                duplicate_scheme_open_warning(
                                    &scheme,
                                    &claimants,
                                    foreground_bundle.as_deref(),
                                    &after.app,
                                ),
                                state.as_object_mut(),
                            ) {
                                fields.insert("warning".to_owned(), warning.into());
                            }
                        }
                    }
                }
                Ok(state)
            }),
            "sim.touchPath" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let points = path(params, &["x", "y"])?;
                let timed = timed(
                    &points,
                    number("duration"),
                    |point| json!({ "x": point.first(), "y": point.get(1) }),
                );
                manager
                    .request("touchPath", json!({ "udid": device.udid, "points": timed }))
                    .await?;
                settled_state(manager, agent_id, Some(before), report(params)?).await
            }),
            "sim.touch2Path" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let before = read_screen(manager, &device).await?;
                let points = path(params, &["x1", "y1", "x2", "y2"])?;
                let timed = timed(&points, number("duration"), |point| {
                    json!({
                        "x": point.first(),
                        "y": point.get(1),
                        "x2": point.get(2),
                        "y2": point.get(3),
                    })
                });
                manager
                    .request(
                        "touch2Path",
                        json!({ "udid": device.udid, "points": timed }),
                    )
                    .await?;
                settled_state(manager, agent_id, Some(before), report(params)?).await
            }),
            "sim.detach" => {
                return {
                    let device = manager.release(agent_id).ok_or_else(|| {
                        manager
                            .detach_reason_error(agent_id)
                            .unwrap_or_else(|| "no simulator is attached".into())
                    })?;
                    Ok(
                        json!({ "detached": format!("{} ({})", device.name, device.os), "udid": device.udid }),
                    )
                }
            }
            "sim.logs" => Box::pin(async move { logs(manager, agent_id, params).await }),
            "sim.rotate" => Box::pin(async move {
                let device = attached(manager, agent_id)?;
                let orientation = text("orientation").ok_or("orientation is required")?;
                let before = read_screen(manager, &device)
                    .await
                    .ok()
                    .and_then(|read| read.size);
                manager
                    .request(
                        "orientation",
                        json!({ "udid": device.udid, "orientation": orientation }),
                    )
                    .await?;
                turned(
                    manager,
                    &device,
                    before,
                    orientation.starts_with("landscape"),
                )
                .await?;
                settled_state(manager, agent_id, None, Report::Full).await
            }),
            other => return Err(format!("unknown simulator method {other}")),
        };
    fut.await
}

/// What `workspace_inspect` says about simulators: whether this agent was
/// offered the tools, why not, and the device it holds.
pub fn inspect(manager: &SimulatorManager, agent_id: Option<&str>) -> Value {
    let attached = agent_id.and_then(|agent_id| manager.attached(agent_id));
    let available = agent_id
        .and_then(|agent_id| manager.offered_to(agent_id))
        .unwrap_or_else(|| manager.offered());
    let reason = (!available).then(|| {
        manager.unavailable().unwrap_or_else(|| {
            if manager.enabled() {
                "This agent started before the iOS Simulator tools were turned on; start a new one to use them.".into()
            } else {
                TURNED_OFF.into()
            }
        })
    });
    json!({
        "available": available,
        "reason": reason,
        "attached": attached.map(|device| json!({ "udid": device.udid, "name": device.name, "os": device.os })),
    })
}
