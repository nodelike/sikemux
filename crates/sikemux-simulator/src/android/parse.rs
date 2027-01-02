use serde_json::{json, Value};

use crate::SimResult;

use super::{Display, LOW_DATA_KB, MAX_REPORTED_PACKAGES, MAX_WARNING_PACKAGES};

pub(super) fn display_from_value(value: &Value) -> Option<(Display, Option<u8>)> {
    let width = value.get("width")?.as_f64()?;
    let height = value.get("height")?.as_f64()?;
    let density = value.get("density")?.as_f64()?;
    if width <= 0. || height <= 0. || density <= 0. {
        return None;
    }
    let rotation = value
        .get("rotation")
        .and_then(Value::as_u64)
        .and_then(|r| u8::try_from(r).ok())
        .filter(|r| *r <= 3);
    Some((
        Display {
            width,
            height,
            scale: density / 160.,
        },
        rotation,
    ))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct DisplayState {
    pub(super) physical_size: Option<(f64, f64)>,
    pub(super) override_size: Option<(f64, f64)>,
    pub(super) physical_density: Option<f64>,
    pub(super) override_density: Option<f64>,
    pub(super) font_scale: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct AttachProbe {
    pub(super) display: DisplayState,
    pub(super) boot_completed: Option<bool>,
    pub(super) system_server_pid: Option<i64>,
    pub(super) package_ready: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RuntimeProbe {
    pub(super) system_server_pid: Option<i64>,
    pub(super) window_missing: bool,
    pub(super) activity_missing: bool,
    pub(super) accessibility_missing: bool,
    pub(super) package_missing: bool,
    pub(super) data_space: Option<DataSpace>,
}

impl RuntimeProbe {
    pub(super) fn services_missing(&self) -> bool {
        self.window_missing
            || self.activity_missing
            || self.accessibility_missing
            || self.package_missing
    }
}

impl DisplayState {
    pub(super) fn effective_display(&self) -> Option<Display> {
        let (width, height) = self.override_size.or(self.physical_size)?;
        let density = self
            .override_density
            .or(self.physical_density)
            .unwrap_or(160.);
        (width > 0. && height > 0. && density > 0.).then_some(Display {
            width,
            height,
            scale: density / 160.,
        })
    }

    pub(super) fn size_overridden(&self) -> Option<(f64, f64)> {
        self.override_size
            .filter(|ov| self.physical_size != Some(*ov))
    }

    pub(super) fn density_overridden(&self) -> Option<f64> {
        self.override_density.filter(|ov| {
            self.physical_density
                .is_none_or(|phys| (*ov - phys).abs() > 0.5)
        })
    }

    pub(super) fn font_scale_overridden(&self) -> Option<f64> {
        self.font_scale
            .filter(|scale| scale.is_finite() && (*scale - 1.0).abs() > 0.001)
    }

    pub(super) fn has_overrides(&self) -> bool {
        self.size_overridden().is_some()
            || self.density_overridden().is_some()
            || self.font_scale_overridden().is_some()
    }

    pub(super) fn reset_plan(&self) -> (Vec<&'static str>, Vec<String>) {
        let mut commands = Vec::new();
        let mut changes = Vec::new();
        if let Some((w, h)) = self.size_overridden() {
            commands.push("wm size reset");
            match self.physical_size {
                Some((pw, ph)) => {
                    changes.push(format!(
                        "size {}x{} -> {}x{}",
                        w as u32, h as u32, pw as u32, ph as u32
                    ));
                }
                None => changes.push(format!("size {}x{}", w as u32, h as u32)),
            }
        }
        if let Some(density) = self.density_overridden() {
            commands.push("wm density reset");
            match self.physical_density {
                Some(phys) => {
                    changes.push(format!("density {} -> {}", density as u32, phys as u32))
                }
                None => changes.push(format!("density {}", density as u32)),
            }
        }
        if let Some(scale) = self.font_scale_overridden() {
            commands.push("settings put system font_scale 1.0");
            changes.push(format!("font_scale {scale} -> 1.0"));
        }
        (commands, changes)
    }

    pub(super) fn describe_overrides(&self) -> Vec<String> {
        let mut items = Vec::new();
        if let Some((w, h)) = self.size_overridden() {
            items.push(format!("size {}x{}", w as u32, h as u32));
        }
        if let Some(density) = self.density_overridden() {
            items.push(format!("density {}", density as u32));
        }
        if let Some(scale) = self.font_scale_overridden() {
            items.push(format!("font_scale {scale}"));
        }
        items
    }
}

pub(super) type Size = (f64, f64);

pub(super) fn parse_size_pair(text: &str) -> Option<Size> {
    let (width, height) = text.trim().split_once('x')?;
    let width = width.trim().parse::<f64>().ok()?;
    let height = height.trim().parse::<f64>().ok()?;
    (width > 0. && height > 0.).then_some((width, height))
}

pub(super) fn parse_wm_size(text: &str) -> (Option<Size>, Option<Size>) {
    let mut physical = None;
    let mut overridden = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((label, value)) = trimmed.split_once(':') else {
            continue;
        };
        let lower = label.to_ascii_lowercase();
        if !lower.contains("size") {
            continue;
        }
        let Some(pair) = parse_size_pair(value) else {
            continue;
        };
        if lower.contains("override") {
            overridden = Some(pair);
        } else {
            physical = Some(pair);
        }
    }
    (physical, overridden)
}

pub(super) fn parse_wm_density(text: &str) -> (Option<f64>, Option<f64>) {
    let mut physical = None;
    let mut overridden = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((label, value)) = trimmed.split_once(':') else {
            continue;
        };
        let lower = label.to_ascii_lowercase();
        if !lower.contains("density") {
            continue;
        }
        let Some(density) = value.trim().parse::<f64>().ok().filter(|d| *d > 0.) else {
            continue;
        };
        if lower.contains("override") {
            overridden = Some(density);
        } else {
            physical = Some(density);
        }
    }
    (physical, overridden)
}

pub(super) fn parse_font_scale(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return None;
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s > 0.)
}

pub(super) fn split_probe_sections(output: &str) -> Vec<String> {
    let mut sections = vec![String::new()];
    for line in output.lines() {
        if line.trim() == "---" {
            sections.push(String::new());
        } else {
            if let Some(current) = sections.last_mut() {
                if !current.is_empty() {
                    current.push('\n');
                }
                current.push_str(line);
            }
        }
    }
    sections
}

pub(super) fn parse_display_probe(output: &str) -> DisplayState {
    let sections = split_probe_sections(output);
    let size_text = sections.first().map(String::as_str).unwrap_or_default();
    let density_text = sections.get(1).map(String::as_str).unwrap_or(size_text);
    let (physical_size, override_size) = parse_wm_size(size_text);
    let (physical_density, override_density) = parse_wm_density(density_text);
    DisplayState {
        physical_size,
        override_size,
        physical_density,
        override_density,
        font_scale: None,
    }
}

pub(super) fn parse_attach_probe(output: &str) -> AttachProbe {
    let sections = split_probe_sections(output);
    let mut display = parse_display_probe(output);
    display.font_scale = sections.get(2).and_then(|text| parse_font_scale(text));
    let boot_completed = sections.get(3).map(|text| text.trim() == "1");
    let system_server_pid = sections
        .get(4)
        .and_then(|text| text.split_whitespace().next())
        .and_then(|pid| pid.parse().ok());
    let package_ready = (sections.len() > 5).then(|| {
        let svc_ok = sections.get(5).is_none_or(|text| !service_missing(text));
        let pm_ok = sections
            .get(6)
            .is_none_or(|text| text.contains("package:") && !service_missing(text));
        svc_ok && pm_ok
    });
    AttachProbe {
        display,
        boot_completed,
        system_server_pid,
        package_ready,
    }
}

pub(super) fn service_missing(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("not found")
        || lower.contains("can't find service")
        || lower.contains("could not access the package manager")
}

pub(super) fn parse_runtime_probe(output: &str) -> RuntimeProbe {
    let sections = split_probe_sections(output);
    let system_server_pid = sections
        .first()
        .and_then(|text| text.split_whitespace().next())
        .and_then(|pid| pid.parse().ok());
    let window_missing = sections.get(1).is_some_and(|text| service_missing(text));
    let activity_missing = sections.get(2).is_some_and(|text| service_missing(text));
    let data_space = sections.get(3).and_then(|text| parse_df_k(text));
    let accessibility_missing = sections.get(4).is_some_and(|text| service_missing(text));
    let package_missing = sections.get(5).is_some_and(|text| service_missing(text));
    RuntimeProbe {
        system_server_pid,
        window_missing,
        activity_missing,
        accessibility_missing,
        package_missing,
        data_space,
    }
}

pub(super) fn parse_boot_ready_probe(output: &str) -> bool {
    let sections = split_probe_sections(output);
    let [boot, pkg, activity, pm, ..] = sections.as_slice() else {
        return output.trim() == "1";
    };
    boot.trim() == "1"
        && !service_missing(pkg)
        && !service_missing(activity)
        && pm.contains("package:")
        && !service_missing(pm)
}

pub(super) fn parse_package_ready_probe(output: &str) -> bool {
    let sections = split_probe_sections(output);
    let [boot, pkg, activity, pm, ..] = sections.as_slice() else {
        return output.contains("package:") && !service_missing(output);
    };
    boot.trim() != "0"
        && !service_missing(pkg)
        && !service_missing(activity)
        && pm.contains("package:")
        && !service_missing(pm)
}

pub(super) fn combine_shell_output(stdout: &str, stderr: &str) -> String {
    let stdout = stdout.trim_end();
    let stderr = stderr.trim();
    match (stdout.is_empty(), stderr.is_empty()) {
        (_, true) => stdout.to_owned(),
        (true, false) => stderr.to_owned(),
        (false, false) => format!("{stdout}\n{stderr}"),
    }
}

pub(super) fn combine_adb_error(stderr: &str, stdout: &str) -> String {
    let stderr = stderr.trim();
    let stdout = stdout.trim();
    if stderr.is_empty() {
        return stdout.to_owned();
    }
    if is_blank_install_error(stderr) && !stdout.is_empty() {
        let extra: Vec<&str> = stdout
            .lines()
            .map(str::trim)
            .filter(|line| {
                !line.is_empty()
                    && !line.eq_ignore_ascii_case("performing streamed install")
                    && !line.eq_ignore_ascii_case("performing push install")
            })
            .collect();
        if !extra.is_empty() {
            return format!("{stderr} {}", extra.join("; "));
        }
    }
    stderr.to_owned()
}

pub(super) fn is_blank_install_error(error: &str) -> bool {
    let trimmed = error.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut saw_blank_install_line = false;
    for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let lower = line.to_ascii_lowercase();
        if lower == "performing streamed install" || lower == "performing push install" {
            continue;
        }
        if let Some(pos) = lower.find("failed to install ") {
            if let Some(tail) = lower.get(pos + "failed to install ".len()..) {
                if let Some((_, reason)) = tail.rsplit_once(':') {
                    if reason.trim().is_empty() {
                        saw_blank_install_line = true;
                        continue;
                    }
                }
            }
        }
        return false;
    }
    saw_blank_install_line
}

pub(super) fn is_package_manager_unavailable_error(error: &str) -> bool {
    if is_runtime_restart_error(error) {
        return true;
    }
    let lower = error.to_ascii_lowercase();
    lower.contains("could not access the package manager")
        || lower.contains("is the system running")
        || lower.contains("failed to create session")
        || lower.contains("deadobject")
        || lower.contains("binder has been finalized")
}

pub(super) fn is_retryable_install_error(error: &str) -> bool {
    is_transient_adb_error(error)
        || is_package_manager_unavailable_error(error)
        || is_blank_install_error(error)
}

pub(super) fn install_unavailable_error(
    serial: &str,
    error: &str,
    probe: Option<&RuntimeProbe>,
) -> String {
    let space = probe.and_then(|p| p.data_space);
    let hint = low_data_restart_hint(space);
    let detail = if error.trim().is_empty() {
        "empty error from adb install"
    } else {
        error.trim()
    };
    if probe.is_some_and(RuntimeProbe::services_missing) {
        format!(
            "adb install failed while Android runtime (system_server / PackageManager) was starting or restarting on {serial} ({detail}); wait a moment and retry sim install.{hint}"
        )
    } else if is_blank_install_error(error) {
        format!(
            "adb install failed without a reason on {serial} ({detail}); PackageManager or system_server may have been starting or restarting. Retry sim install or check sim logs.{hint}"
        )
    } else {
        format!(
            "adb install failed because PackageManager was unavailable on {serial} ({detail}); wait a moment and retry sim install.{hint}"
        )
    }
}

pub(super) fn install_args<'a>(serial: &'a str, flags: &[&'a str], path: &'a str) -> Vec<&'a str> {
    let mut args = Vec::with_capacity(flags.len() + 4);
    args.push("-s");
    args.push(serial);
    args.push("install");
    args.extend_from_slice(flags);
    args.push(path);
    args
}

pub(super) fn is_transient_adb_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("device offline")
        || lower.contains("failed to get feature set")
        || lower.contains("protocol fault")
        || lower.contains("broken pipe")
        || lower.contains("error: closed")
        || lower.contains("not found")
        || lower.contains("no devices/emulators found")
}

pub(super) fn turned(display: Display, orientation: &str) -> (f64, f64) {
    if orientation.starts_with("landscape") {
        (display.height, display.width)
    } else {
        (display.width, display.height)
    }
}

pub(super) fn rotation_of(name: &str) -> Option<u8> {
    match name {
        "portrait" => Some(0),
        "landscapeLeft" => Some(1),
        "portraitUpsideDown" => Some(2),
        "landscapeRight" => Some(3),
        _ => None,
    }
}

pub(super) fn orientation_name(rotation: u8) -> &'static str {
    match rotation {
        1 => "landscapeLeft",
        2 => "portraitUpsideDown",
        3 => "landscapeRight",
        _ => "portrait",
    }
}

pub(super) fn key_code(key: &str) -> Option<i64> {
    Some(match key {
        "Enter" => 66,
        "Backspace" => 67,
        "Delete" => 112,
        "Escape" => 111,
        "ArrowUp" => 19,
        "ArrowDown" => 20,
        "ArrowLeft" => 21,
        "ArrowRight" => 22,
        "Tab" => 61,
        _ => return None,
    })
}

pub(super) fn button_code(button: &str) -> Option<i64> {
    Some(match button {
        "home" => 3,
        "back" => 4,
        "lock" => 26,
        "volumeUp" => 24,
        "volumeDown" => 25,
        _ => return None,
    })
}

/// The Android release an API level shipped as.
pub(crate) fn android_version(api: &str) -> String {
    let level: u32 = api
        .split('.')
        .next()
        .and_then(|level| level.parse().ok())
        .unwrap_or(0);
    let release = match level {
        0..=27 => return format!("Android API {api}"),
        28 => "9".to_owned(),
        29 => "10".to_owned(),
        30 => "11".to_owned(),
        31 => "12".to_owned(),
        32 => "12L".to_owned(),
        level => (level - 20).to_string(),
    };
    format!("Android {release}")
}

/// One argument for the device's shell, quoted so nothing in it is read as shell syntax.
pub(super) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

pub(super) fn launch_command(activity: &str, arguments: Option<&Value>) -> String {
    let extras: String = arguments
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|argument| format!(" {}", quoted(argument)))
        .collect();
    format!("am start -S -n {}{extras}", quoted(activity))
}

pub(super) fn parse_am_start_error(output: &str) -> Option<String> {
    let mut errors = Vec::new();
    for line in output.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("Error:")
            || line.starts_with("Error type ")
            || line.starts_with("Exception occurred")
            || line.contains("SecurityException:")
            || line.contains("AndroidException:")
            || line.contains("Permission Denial:")
            || line.contains("Can't find service:")
            || line.contains("DeadSystemException")
            || line.contains("DeadObjectException")
            || line.contains("ServiceNotFoundException")
        {
            errors.push(line);
        }
    }
    (!errors.is_empty()).then(|| errors.join("; "))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AmStartOutcome {
    Started,
    DeliveredToExisting,
    Retryable(String),
    Error(String),
}

pub(super) fn classify_am_start_output(output: &str) -> AmStartOutcome {
    if is_runtime_restart_error(output) || is_package_manager_unavailable_error(output) {
        let reason = parse_am_start_error(output).unwrap_or_else(|| output.trim().to_owned());
        return AmStartOutcome::Retryable(reason);
    }
    if let Some(error) = parse_am_start_error(output) {
        return AmStartOutcome::Error(error);
    }
    for line in output.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("Warning: Activity not started") {
            let lower = line.to_ascii_lowercase();
            if lower.contains("delivered to currently running")
                || lower.contains("brought to the front")
            {
                return AmStartOutcome::DeliveredToExisting;
            }
            return AmStartOutcome::Retryable(line.to_owned());
        }
    }
    AmStartOutcome::Started
}

pub(super) fn is_transient_post_install_am_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("does not exist") || lower.contains("unable to resolve intent")
}

pub(super) fn parse_launcher_activities(output: &str, package: &str) -> Vec<String> {
    let mut seen = Vec::new();
    for line in output.lines().map(str::trim) {
        let Some((pkg, cls)) = line.split_once('/') else {
            continue;
        };
        if pkg == package
            && !cls.is_empty()
            && !cls.chars().any(char::is_whitespace)
            && !seen.iter().any(|existing| existing == line)
        {
            seen.push(line.to_owned());
        }
    }
    seen
}

/// Picks the primary launcher activity when a package exposes multiple `MAIN`/`LAUNCHER`
/// entries (such as an app's main activity alongside a secondary shortcut or `<activity-alias>`).
pub(super) fn pick_primary_launcher_activity(
    package: &str,
    candidates: &[String],
) -> Option<String> {
    let rank = |component: &str| -> u8 {
        let Some((pkg, cls)) = component.split_once('/') else {
            return u8::MAX;
        };
        if pkg != package || cls.is_empty() {
            return u8::MAX;
        }
        let short = cls.rsplit('.').next().unwrap_or(cls).to_ascii_lowercase();
        let is_alias = short.ends_with("alias");
        if !is_alias
            && matches!(
                short.as_str(),
                "mainactivity"
                    | "launcheractivity"
                    | "homeactivity"
                    | "entryactivity"
                    | "startactivity"
                    | "splashactivity"
                    | "rootactivity"
            )
        {
            0
        } else if !is_alias && (short.contains("main") || short.contains("launcher")) {
            1
        } else if !is_alias {
            2
        } else {
            3
        }
    };
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| rank(c) < u8::MAX)
        .min_by_key(|(idx, c)| (rank(c), *idx))
        .map(|(_, c)| c.clone())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DeviceState {
    Ready,
    Unauthorized,
    NotFound(String),
    Transient(String),
}

pub(super) fn classify_device_state(result: Result<String, String>) -> DeviceState {
    match result {
        Ok(output) => match output.trim() {
            "device" => DeviceState::Ready,
            "unauthorized" => DeviceState::Unauthorized,
            other => DeviceState::Transient(other.to_owned()),
        },
        Err(error) => {
            let lower = error.to_ascii_lowercase();
            if lower.contains("unauthorized") {
                DeviceState::Unauthorized
            } else if lower.contains("not found") || lower.contains("no devices/emulators found") {
                DeviceState::NotFound(error)
            } else {
                DeviceState::Transient(error)
            }
        }
    }
}

pub(super) fn not_ready_error(serial: &str, detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        format!("{serial} is not ready; it may still be starting, or be unplugged")
    } else {
        format!("{serial} is not ready; it may still be starting, or be unplugged ({detail})")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DataSpace {
    pub(super) total_kb: u64,
    pub(super) used_kb: u64,
    pub(super) available_kb: u64,
    pub(super) used_percent: u8,
}

impl DataSpace {
    pub(super) fn total_mb(self) -> u64 {
        self.total_kb / 1024
    }

    pub(super) fn available_mb(self) -> u64 {
        self.available_kb / 1024
    }
}

pub(super) fn parse_df_k(output: &str) -> Option<DataSpace> {
    let tokens: Vec<&str> = output
        .lines()
        .skip(1)
        .flat_map(str::split_whitespace)
        .collect();
    for idx in 0..tokens.len() {
        let Some(total_kb) = tokens.get(idx).and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        let Some(used_kb) = tokens
            .get(idx + 1)
            .and_then(|value| value.parse::<u64>().ok())
        else {
            continue;
        };
        let Some(available_kb) = tokens
            .get(idx + 2)
            .and_then(|value| value.parse::<u64>().ok())
        else {
            continue;
        };
        if total_kb == 0 {
            return None;
        }
        let used_percent = tokens
            .get(idx + 3)
            .and_then(|value| value.strip_suffix('%'))
            .and_then(|value| value.parse::<u8>().ok())
            .unwrap_or_else(|| ((used_kb.saturating_mul(100)) / total_kb).min(100) as u8);
        return Some(DataSpace {
            total_kb,
            used_kb,
            available_kb,
            used_percent,
        });
    }
    None
}

pub(super) fn is_dead_session_error(error: &str) -> bool {
    error.contains("helper stopped")
        || error.contains("DeadSystem")
        || error.contains("DeadObject")
        || error.contains("Binder has been finalized")
        || error.contains("UiAutomation not connected")
}

pub(super) fn is_runtime_restart_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("can't find service")
        || lower.contains("service window: not found")
        || lower.contains("service activity: not found")
        || lower.contains("service accessibility: not found")
        || lower.contains("service package: not found")
        || lower.contains("servicenotfoundexception")
        || lower.contains("deadsystem")
}

pub(super) fn low_data_restart_hint(space: Option<DataSpace>) -> String {
    match space {
        Some(space) if space.available_kb < LOW_DATA_KB => format!(
            " Low /data storage ({} MB free of {} MB) may have triggered the restart.",
            space.available_mb(),
            space.total_mb()
        ),
        _ => String::new(),
    }
}

pub(super) fn runtime_restarting_error(serial: &str, space: Option<DataSpace>) -> String {
    format!(
        "Android runtime (system_server) is restarting on {serial} (window service unavailable); wait a moment and call sim state.{}",
        low_data_restart_hint(space)
    )
}

pub(super) fn runtime_restarted_error(
    serial: &str,
    kind: &str,
    space: Option<DataSpace>,
) -> String {
    format!(
        "Android runtime (system_server) restarted on {serial} during `{kind}`; helper reconnected, but the foreground app may have reset (call sim state or relaunch).{}",
        low_data_restart_hint(space)
    )
}

pub(super) fn runtime_restarted_warning(serial: &str, space: Option<DataSpace>) -> String {
    format!(
        "Android runtime (system_server) restarted on {serial}; helper reconnected, so the foreground app may have reset.{}",
        low_data_restart_hint(space)
    )
}

pub(super) fn emulator_stopped_error(serial: &str, kind: &str) -> String {
    format!("{serial} stopped while running `{kind}`; call sim attach to restart it")
}

pub(super) fn low_storage_warning_for(
    space: DataSpace,
    packages: &[(String, u64)],
    serial: Option<&str>,
) -> Option<String> {
    if space.available_kb >= LOW_DATA_KB {
        return None;
    }
    let trim_cmd = match serial {
        Some(serial) => format!("adb -s {serial} shell pm trim-caches 1G"),
        None => "adb shell pm trim-caches 1G".to_owned(),
    };
    let small_partition = space.total_kb <= 7 * 1024 * 1024;
    let third_party_kb: u64 = packages.iter().map(|(_, kb)| *kb).sum();
    let mostly_system = !packages.is_empty() && third_party_kb.saturating_mul(4) < space.used_kb;
    let mut message = format!(
        "Low /data storage: {} MB free ({}% used of {} MB)",
        space.available_mb(),
        space.used_percent,
        space.total_mb(),
    );
    if !packages.is_empty() {
        message.push_str(&format!(
            "; largest apps: {}",
            format_package_sizes_limit(packages, MAX_WARNING_PACKAGES),
        ));
    }
    if mostly_system {
        message.push_str(" (most space is system/caches)");
    }
    message.push_str("; APK installs may fail and Android may soft-restart");
    message.push_str(&format!(
        ". Free space with sim uninstall <bundleId>, trim caches ({trim_cmd})"
    ));
    if small_partition {
        message.push_str(", or raise disk.dataPartition.size in the AVD config.ini");
    }
    message.push('.');
    Some(message)
}

pub(super) fn parse_package_sizes(output: &str) -> Vec<(String, u64)> {
    let mut packages: Vec<(String, u64)> = output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let kb = parts.next()?.parse::<u64>().ok()?;
            let package = parts.next()?.trim();
            (!package.is_empty()).then(|| (package.to_owned(), kb))
        })
        .collect();
    packages.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    packages
}

pub(super) fn format_package_sizes(packages: &[(String, u64)]) -> String {
    format_package_sizes_limit(packages, MAX_REPORTED_PACKAGES)
}

pub(super) fn format_package_sizes_limit(packages: &[(String, u64)], limit: usize) -> String {
    let mut shown: Vec<String> = packages
        .iter()
        .take(limit)
        .map(|(package, kb)| match *kb {
            0 => package.clone(),
            1..1024 => format!("{package} (<1 MB)"),
            kb => format!("{package} ({} MB)", (kb + 512) / 1024),
        })
        .collect();
    if let Some(extra) = packages.len().checked_sub(limit) {
        if extra > 0 {
            shown.push(format!("+{extra} more"));
        }
    }
    shown.join(", ")
}

pub(super) const MIN_INSTALL_RESERVE_KB: u64 = 64 * 1024;
pub(super) const MAX_INSTALL_RESERVE_KB: u64 = 500 * 1024;
// Installed APK + extracted native libs + dex2oat artifacts typically expand to ~2.5-3x APK size.
const APK_INSTALL_MULTIPLIER: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReinstallSpaceCheck {
    pub(super) available_kb: u64,
    pub(super) existing_pkg_kb: u64,
    pub(super) projected_free_kb: u64,
    pub(super) apk_kb: u64,
    pub(super) required_kb: u64,
}

impl ReinstallSpaceCheck {
    pub(super) fn evaluate(space: DataSpace, apk_kb: u64, existing_pkg_kb: u64) -> Self {
        let reserve_kb =
            (space.total_kb / 20).clamp(MIN_INSTALL_RESERVE_KB, MAX_INSTALL_RESERVE_KB);
        let required_kb = apk_kb
            .saturating_mul(APK_INSTALL_MULTIPLIER)
            .saturating_add(reserve_kb);
        let projected_free_kb = space.available_kb.saturating_add(existing_pkg_kb);
        Self {
            available_kb: space.available_kb,
            existing_pkg_kb,
            projected_free_kb,
            apk_kb,
            required_kb,
        }
    }

    pub(super) fn fits(self) -> bool {
        self.projected_free_kb >= self.required_kb
    }

    pub(super) fn available_mb(self) -> u64 {
        self.available_kb / 1024
    }

    pub(super) fn existing_pkg_mb(self) -> u64 {
        self.existing_pkg_kb / 1024
    }

    pub(super) fn projected_free_mb(self) -> u64 {
        self.projected_free_kb / 1024
    }

    pub(super) fn apk_mb(self) -> u64 {
        self.apk_kb.div_ceil(1024).max(1)
    }

    pub(super) fn required_mb(self) -> u64 {
        self.required_kb.div_ceil(1024)
    }
}

pub(super) fn is_insufficient_storage(error: &str) -> bool {
    error.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE")
}

pub(super) fn insufficient_storage_error(
    error: &str,
    space: Option<DataSpace>,
    packages: &[(String, u64)],
) -> String {
    if !is_insufficient_storage(error) {
        return error.to_owned();
    }
    let mut detail = match space {
        Some(space) => format!(
            "/data has {} MB free ({}% used of {} MB) even after trimming caches",
            space.available_mb(),
            space.used_percent,
            space.total_mb(),
        ),
        None => "/data partition is full even after trimming caches".to_owned(),
    };
    if !packages.is_empty() {
        detail.push_str("; largest third-party apps (APK/code): ");
        detail.push_str(&format_package_sizes(packages));
    }
    detail.push_str(
        ". Free space with sim uninstall <bundleId> on unused apps, or wipe/recreate the AVD with a larger data partition in Android Studio.",
    );
    format!("{error} ({detail})")
}

pub(super) fn reinstall_refused_storage_error(
    error: &str,
    package: &str,
    space: Option<DataSpace>,
    check: Option<ReinstallSpaceCheck>,
    packages: &[(String, u64)],
) -> String {
    let mut detail = match (space, check) {
        (Some(space), Some(check)) if check.existing_pkg_kb >= 1024 => format!(
            "refused to uninstall existing {package} (~{} MB) because /data has {} MB free ({}% used of {} MB; ~{} MB after uninstall) and installing this {} MB APK needs at least ~{} MB free (APK + unpacked dex/oat + Android storage reserve); existing {package} was left intact",
            check.existing_pkg_mb(),
            check.available_mb(),
            space.used_percent,
            space.total_mb(),
            check.projected_free_mb(),
            check.apk_mb(),
            check.required_mb(),
        ),
        (Some(space), Some(check)) => format!(
            "refused to uninstall existing {package} because /data has {} MB free ({}% used of {} MB) and installing this {} MB APK needs at least ~{} MB free (APK + unpacked dex/oat + Android storage reserve); existing {package} was left intact",
            check.available_mb(),
            space.used_percent,
            space.total_mb(),
            check.apk_mb(),
            check.required_mb(),
        ),
        (Some(space), None) => format!(
            "refused to uninstall existing {package} because the APK size could not be verified against /data ({} MB free, {}% used of {} MB); existing {package} was left intact",
            space.available_mb(),
            space.used_percent,
            space.total_mb(),
        ),
        (None, _) => format!(
            "refused to uninstall existing {package} because available /data space could not be verified before reinstalling; existing {package} was left intact",
        ),
    };
    if !packages.is_empty() {
        detail.push_str("; largest third-party apps (APK/code): ");
        detail.push_str(&format_package_sizes(packages));
    }
    detail.push_str(
        ". Free space with sim uninstall <bundleId> on unused apps, or wipe/recreate the AVD with a larger data partition in Android Studio.",
    );
    format!("{error} ({detail})")
}

pub(super) fn save_screenshot(shot: &Value, path: &str) -> SimResult<Value> {
    use base64::Engine;
    let path = sikemux_process::paths::expand_home(path);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(shot["png"].as_str().unwrap_or_default())
        .map_err(|error| error.to_string())?;
    std::fs::write(&path, &bytes).map_err(|error| {
        format!(
            "could not save the screenshot to {}: {error}",
            path.display()
        )
    })?;
    Ok(
        json!({ "path": path, "bytes": bytes.len(), "width": shot["width"], "height": shot["height"] }),
    )
}

pub(super) fn tree_has_elements(reply: &Value) -> bool {
    reply["elements"].as_array().is_some_and(|elements| {
        elements.iter().any(|element| {
            if element["type"] == "Application" {
                element["children"]
                    .as_array()
                    .is_some_and(|children| !children.is_empty())
            } else {
                true
            }
        })
    })
}

/// Turns the device program's read into the iOS helper's shape: the app in front,
/// holding its elements in points.
pub(super) fn tree(read: &Value, scale: f64, launcher: Option<&str>, pid: Option<i64>) -> Value {
    let package = read["package"].as_str().unwrap_or_default();
    let frame = |bounds: &Value| {
        let side = |index: usize| bounds[index].as_f64().unwrap_or(0.) / scale;
        json!({ "x": side(0), "y": side(1), "width": side(2) - side(0), "height": side(3) - side(1) })
    };
    let children: Vec<Value> = read["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| element(node, frame(&node["bounds"])))
        .collect();
    if package.is_empty() {
        return json!({ "elements": children });
    }
    let label = if Some(package) == launcher {
        "Home Screen"
    } else {
        package
    };
    json!({
        "elements": [{
            "type": "Application",
            "label": label,
            "bundleId": package,
            "pid": pid,
            "frame": frame(&read["bounds"]),
            "children": children,
        }]
    })
}

pub(super) fn element(node: &Value, frame: Value) -> Option<Value> {
    let text = |key: &str| node[key].as_str().unwrap_or_default();
    let flag = |key: &str| node[key].as_bool() == Some(true);
    let class = text("class").rsplit('.').next().unwrap_or_default();
    let editable = flag("editable");
    let role = if editable {
        if flag("password") {
            "SecureTextField"
        } else {
            "TextField"
        }
    } else if class.contains("Switch") || class == "ToggleButton" {
        "Switch"
    } else if class.contains("CheckBox") {
        "CheckBox"
    } else if class.contains("RadioButton") {
        "RadioButton"
    } else if class.contains("SeekBar") || class.contains("Slider") {
        "Slider"
    } else if class.contains("Button") || flag("clickable") {
        "Button"
    } else if class.contains("Image") {
        "Image"
    } else if flag("scrollable") {
        "ScrollView"
    } else if class.contains("Text") {
        "StaticText"
    } else {
        "GenericElement"
    };
    let (description, words) = (text("description"), text("text"));
    let (label, value) = if editable {
        let label = [description, text("hint")]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or_default();
        (label.to_owned(), words.to_owned())
    } else if flag("checkable") {
        let label = if words.is_empty() { description } else { words };
        (
            label.to_owned(),
            if flag("checked") { "1" } else { "0" }.to_owned(),
        )
    } else {
        (
            if description.is_empty() {
                words
            } else {
                description
            }
            .to_owned(),
            if description.is_empty() {
                String::new()
            } else {
                words.to_owned()
            },
        )
    };
    let identifier = text("id").rsplit(":id/").next().unwrap_or_default();
    let reachable = editable || flag("clickable") || flag("checkable") || flag("scrollable");
    if label.is_empty() && value.is_empty() && !reachable {
        return None;
    }
    let side = |name: &str| frame.get(name).and_then(Value::as_f64).unwrap_or(0.);
    if side("width") <= 0. || side("height") <= 0. {
        return None;
    }
    Some(json!({
        "type": role,
        "label": label,
        "value": value,
        "identifier": identifier,
        "enabled": flag("enabled"),
        "focused": flag("focused"),
        "frame": frame,
    }))
}
