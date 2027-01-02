use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::android::is_android;
use crate::{pause, remaining, SimulatorManager};

use super::devices::{attached, near_deadline, Device};
use super::screen::{
    elements_from, is_launching, launching, read_screen, report, settled_state_with_read, Read,
    HOME_SCREEN, SYSTEM,
};
use super::typing::non_status_bar_changed;
use super::{
    DEFAULT_LOG_LINES, IOS_LOG_CAPACITY, LAUNCH_IN_FLIGHT, LAUNCH_READS, MAX_LOG_BYTES,
    MAX_LOG_LINE, MAX_LOG_LINES, SETTLE_MARGIN,
};

/// Launches an app, or, when an identical launch this agent sent is still under way
/// (and has not reached the front yet), waits for that one rather than starting the app over.
pub(super) async fn launch(
    manager: &SimulatorManager,
    agent_id: &str,
    params: &Value,
) -> Result<Value, String> {
    let device = attached(manager, agent_id)?;
    let before = read_screen(manager, &device).await?;
    let android = is_android(&device.udid);
    let bundle = params
        .get("bundleId")
        .and_then(Value::as_str)
        .ok_or("bundleId is required")?;
    let arguments = params.get("arguments");
    let environment = params.get("environment");
    let mut reusable_in_flight = manager
        .launch_in_flight(agent_id, bundle, arguments, environment, LAUNCH_IN_FLIGHT)
        .filter(|in_flight_pid| !read_shows_app(&before, *in_flight_pid, bundle, android));
    if android {
        if let Some(in_flight_pid) = reusable_in_flight {
            if !manager
                .android()
                .is_launch_alive(&device.udid, bundle, in_flight_pid)
                .await
            {
                manager.forget_launch(agent_id, bundle);
                reusable_in_flight = None;
            }
        }
    }
    let (mut pid, previous_pid) = match reusable_in_flight {
        Some(pid) => (pid, None),
        None => {
            manager.forget_launch(agent_id, bundle);
            let previous_pid = read_shows_app(&before, None, bundle, android)
                .then_some(before.pid)
                .flatten();
            let mut fields = Map::new();
            fields.insert("udid".to_owned(), device.udid.clone().into());
            fields.insert("bundleId".to_owned(), bundle.into());
            if let Some(value) = arguments {
                fields.insert("arguments".to_owned(), value.clone());
            }
            if let Some(value) = environment {
                fields.insert("environment".to_owned(), value.clone());
            }
            let fields = Value::Object(fields);
            manager.note_launch(agent_id, bundle, None, arguments, environment);
            let budget = remaining()
                .unwrap_or(Duration::from_secs(60))
                .saturating_sub(SETTLE_MARGIN);
            let pid = match manager.request_within("launch", fields, budget).await {
                Ok(launched) => {
                    let pid = launched.get("pid").and_then(Value::as_i64);
                    manager.note_launch(agent_id, bundle, pid, arguments, environment);
                    pid
                }
                Err(error) if error.contains("in time") => None,
                Err(error) => {
                    manager.forget_launch(agent_id, bundle);
                    return Err(error);
                }
            };
            (pid, previous_pid)
        }
    };
    let (mut in_front, observed_pid) =
        wait_for_front(manager, &device, pid, bundle, previous_pid).await?;
    if pid.is_none() {
        pid = observed_pid;
    }
    if in_front {
        manager.forget_launch(agent_id, bundle);
    }
    let (mut state, latest) =
        settled_state_with_read(manager, agent_id, Some(before), report(params)?).await?;
    if !in_front && read_matches_launch(&latest, pid, bundle, android, previous_pid) {
        in_front = true;
        if pid.is_none() {
            pid = latest.pid;
        }
        manager.forget_launch(agent_id, bundle);
    }
    if !in_front
        && android
        && !manager
            .android()
            .is_launch_alive(&device.udid, bundle, pid)
            .await
    {
        manager.forget_launch(agent_id, bundle);
        return Err(format!(
            "{bundle} did not open and is no longer running (still on {}); check sim logs for {bundle} and retry sim launch",
            latest.app
        ));
    }
    if let Some(state) = state.as_object_mut() {
        state.insert("pid".to_owned(), pid.into());
        if !in_front {
            state.insert(
                "launching".to_owned(),
                format!(
                    "{bundle} is still launching; call sim state in a moment, or sim launch again, which waits for this launch rather than starting another"
                )
                .into(),
            );
        }
    }
    Ok(state)
}

fn read_shows_app(read: &Read, pid: Option<i64>, bundle: &str, android: bool) -> bool {
    if is_launching(read) {
        return false;
    }
    pid.is_some_and(|target| read.pid == Some(target))
        || read.bundle_id.as_deref() == Some(bundle)
        || (android && read.app == bundle)
}

fn read_matches_launch(
    read: &Read,
    pid: Option<i64>,
    bundle: &str,
    android: bool,
    previous_pid: Option<i64>,
) -> bool {
    if is_launching(read) {
        return false;
    }
    let bundle_matches =
        read.bundle_id.as_deref() == Some(bundle) || (android && read.app == bundle);
    match pid {
        Some(target_pid) => read.pid == Some(target_pid) || (read.pid.is_none() && bundle_matches),
        None => bundle_matches && !(previous_pid.is_some() && read.pid == previous_pid),
    }
}

fn reply_matches_launch(
    reply: &Value,
    pid: Option<i64>,
    bundle: &str,
    android: bool,
    previous_pid: Option<i64>,
) -> Option<Option<i64>> {
    let screen = elements_from(reply, None);
    if launching(&screen) {
        return None;
    }
    let front_pid = frontmost_pid(reply);
    let bundle_matches =
        frontmost_bundle_id(reply).as_deref() == Some(bundle) || (android && screen.0 == bundle);
    match pid {
        Some(target_pid) => (front_pid == Some(target_pid)
            || (front_pid.is_none() && bundle_matches))
            .then_some(front_pid),
        None => (bundle_matches && !(previous_pid.is_some() && front_pid == previous_pid))
            .then_some(front_pid),
    }
}

/// A newly installed app takes a few seconds to open the first time, longer than
/// any screen change is waited for, so a launch waits until its process is in front
/// and has drawn more than a blank launch screen.
async fn wait_for_front(
    manager: &SimulatorManager,
    device: &Device,
    pid: Option<i64>,
    bundle: &str,
    previous_pid: Option<i64>,
) -> Result<(bool, Option<i64>), String> {
    let android = is_android(&device.udid);
    for _ in 0..LAUNCH_READS {
        if near_deadline() {
            return Ok((false, None));
        }
        let reply = manager
            .request("tree", json!({ "udid": device.udid }))
            .await
            .ok();
        if let Some(observed_pid) = reply
            .as_ref()
            .and_then(|reply| reply_matches_launch(reply, pid, bundle, android, previous_pid))
        {
            return Ok((true, observed_pid));
        }
        pause(manager.steps().settle).await?;
    }
    Ok((false, None))
}

pub(crate) fn frontmost_pid(reply: &Value) -> Option<i64> {
    reply["elements"]
        .as_array()?
        .iter()
        .find(|element| element["type"] == "Application")?["pid"]
        .as_i64()
}

pub(crate) fn frontmost_bundle_id(reply: &Value) -> Option<String> {
    reply["elements"]
        .as_array()?
        .iter()
        .find(|element| element["type"] == "Application")?["bundleId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// A path the agent gave, which must name something inside its project.
pub(crate) fn inside_project(project: &str, path: &str) -> Result<PathBuf, String> {
    let confined = sikemux_process::files::confine_to_project(project, path).map_err(|error| {
        if std::fs::metadata(project).is_ok() {
            format!("no app at {}", Path::new(project).join(path).display())
        } else {
            error.to_string()
        }
    })?;
    confined.ok_or_else(|| {
        "the app must be inside the project; build it into the project's folder, such as with xcodebuild -derivedDataPath build, or ./gradlew assembleDebug for Android".into()
    })
}

/// An output file path the agent gave, which may not exist yet and must resolve inside its project
/// or the system temp folder.
pub(crate) fn confine_output_path(project: &str, path: &str) -> Result<PathBuf, String> {
    sikemux_process::files::confine_output_path(project, path)
}

pub(super) fn is_jpeg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LogLevel {
    Verbose = 0,
    Debug = 1,
    Info = 2,
    Warn = 3,
    Error = 4,
}

impl LogLevel {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "verbose" | "v" => Ok(Self::Verbose),
            "debug" | "d" => Ok(Self::Debug),
            "info" | "i" => Ok(Self::Info),
            "warn" | "warning" | "w" => Ok(Self::Warn),
            "error" | "e" => Ok(Self::Error),
            other => Err(format!(
                "level must be verbose, debug, info, warn or error, not {other}"
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Verbose => "verbose",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LogFilter {
    pub level: Option<LogLevel>,
    pub tag: Option<String>,
    pub search: Option<String>,
    pub exclude: Option<String>,
}

impl LogFilter {
    pub(crate) fn from_params(params: &Value) -> Result<Self, String> {
        let level = match params.get("level").and_then(Value::as_str) {
            Some(text) => Some(LogLevel::parse(text)?),
            None => None,
        };
        let opt_text = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Ok(Self {
            level,
            tag: opt_text("tag"),
            search: opt_text("search"),
            exclude: opt_text("exclude"),
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.level.is_none()
            && self.tag.is_none()
            && self.search.is_none()
            && self.exclude.is_none()
    }

    fn matches_text(&self, line: &str) -> bool {
        self.search
            .as_deref()
            .is_none_or(|needle| contains_ignore_ascii_case(line, needle))
            && self
                .exclude
                .as_deref()
                .is_none_or(|needle| !contains_ignore_ascii_case(line, needle))
    }

    pub(crate) fn matches_android(&self, line: &str) -> bool {
        if self.is_empty() {
            return true;
        }
        if !self.matches_text(line) {
            return false;
        }
        if self.level.is_none() && self.tag.is_none() {
            return true;
        }
        let Some((level, tag)) = parse_android_log_meta(line) else {
            return false;
        };
        self.level.is_none_or(|min| level >= min)
            && self
                .tag
                .as_deref()
                .is_none_or(|wanted| tag.eq_ignore_ascii_case(wanted))
    }

    pub(crate) fn matches_ios(&self, line: &str) -> bool {
        if self.is_empty() {
            return true;
        }
        if !self.matches_text(line) {
            return false;
        }
        if self.level.is_none() && self.tag.is_none() {
            return true;
        }
        let Some((level, tag)) = parse_ios_log_meta(line) else {
            return false;
        };
        self.level.is_none_or(|min| level >= min)
            && self
                .tag
                .as_deref()
                .is_none_or(|wanted| ios_tag_matches(tag, wanted))
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn next_ascii_token<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let trimmed = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.is_empty() {
        *rest = trimmed;
        return None;
    }
    match trimmed.find(|c: char| c.is_ascii_whitespace()) {
        Some(end) => {
            let token = trimmed.get(..end)?;
            *rest = trimmed.get(end..).unwrap_or_default();
            Some(token)
        }
        None => {
            *rest = "";
            Some(trimmed)
        }
    }
}

pub(crate) fn parse_android_log_meta(line: &str) -> Option<(LogLevel, &str)> {
    let mut rest = line;
    let _date = next_ascii_token(&mut rest)?;
    let _time = next_ascii_token(&mut rest)?;
    let pid = next_ascii_token(&mut rest)?;
    let tid = next_ascii_token(&mut rest)?;
    if !pid.bytes().all(|b| b.is_ascii_digit()) || !tid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let level = match next_ascii_token(&mut rest)? {
        "V" => LogLevel::Verbose,
        "D" => LogLevel::Debug,
        "I" => LogLevel::Info,
        "W" => LogLevel::Warn,
        "E" | "F" | "A" => LogLevel::Error,
        _ => return None,
    };
    let tail = rest.trim_start();
    let tag = tail.split_once(':').map_or(tail, |(tag, _)| tag).trim();
    Some((level, tag))
}

fn parse_ios_log_meta(line: &str) -> Option<(LogLevel, Option<&str>)> {
    let mut rest = line;
    let date = next_ascii_token(&mut rest)?;
    let time = next_ascii_token(&mut rest)?;
    if !date.contains('-') || !time.contains(':') {
        return None;
    }
    let level = match next_ascii_token(&mut rest)? {
        "Db" => LogLevel::Debug,
        "I" | "In" | "Df" => LogLevel::Info,
        "E" | "Er" | "F" | "Ft" => LogLevel::Error,
        _ => return None,
    };
    let tail = rest.trim_start();
    let tag = tail.split_once(']').and_then(|(_, after)| {
        let inner = after.trim_start().strip_prefix('[')?;
        let (bracket, _) = inner.split_once(']')?;
        (!bracket.is_empty()).then_some(bracket)
    });
    Some((level, tag))
}

fn ios_tag_matches(bracket: Option<&str>, wanted: &str) -> bool {
    let Some(bracket) = bracket else {
        return false;
    };
    if bracket.eq_ignore_ascii_case(wanted) {
        return true;
    }
    bracket
        .split_once(':')
        .is_some_and(|(subsystem, category)| {
            subsystem.eq_ignore_ascii_case(wanted) || category.eq_ignore_ascii_case(wanted)
        })
}

pub(super) async fn logs(
    manager: &SimulatorManager,
    agent_id: &str,
    params: &Value,
) -> Result<Value, String> {
    let device = attached(manager, agent_id)?;
    let cursor = params.get("cursor").and_then(Value::as_u64).unwrap_or(0);
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_LOG_LINES, |limit| limit as usize)
        .clamp(1, MAX_LOG_LINES);
    let process = params.get("process").and_then(Value::as_str);
    let filter = LogFilter::from_params(params)?;
    let android = is_android(&device.udid);
    let mut fields = Map::new();
    fields.insert("udid".to_owned(), device.udid.clone().into());
    fields.insert("after".to_owned(), cursor.into());
    fields.insert(
        "limit".to_owned(),
        if !android && !filter.is_empty() {
            IOS_LOG_CAPACITY
        } else {
            limit
        }
        .into(),
    );
    if let Some(process) = process {
        fields.insert("process".to_owned(), process.into());
    }
    if android {
        if let Some(level) = filter.level {
            fields.insert("level".to_owned(), level.as_str().into());
        }
        if let Some(tag) = &filter.tag {
            fields.insert("tag".to_owned(), tag.as_str().into());
        }
        if let Some(search) = &filter.search {
            fields.insert("search".to_owned(), search.as_str().into());
        }
        if let Some(exclude) = &filter.exclude {
            fields.insert("exclude".to_owned(), exclude.as_str().into());
        }
    }
    let generation = params
        .get("generation")
        .and_then(Value::as_i64)
        .or_else(|| manager.log_generation(agent_id, process));
    if let Some(generation) = generation {
        fields.insert("generation".to_owned(), generation.into());
    }
    let mut reply = manager.request("logs", Value::Object(fields)).await?;
    if let Some(generation) = reply.get("generation").and_then(Value::as_i64) {
        manager.set_log_generation(agent_id, process, generation);
    }
    if let Some(fields) = reply.as_object_mut() {
        if fields.remove("reset") == Some(Value::Bool(true)) && cursor > 0 {
            fields.insert(
                "restarted".into(),
                "the log started over, as when the device or Sikemux's simulator helper restarts, so these lines are read from its start; use the new cursor from here".into(),
            );
        }
    }
    if !android && !filter.is_empty() {
        filter_ios_logs(&mut reply, &filter, limit, MAX_LOG_BYTES);
    } else {
        cap_logs(&mut reply, MAX_LOG_BYTES);
    }
    Ok(reply)
}

pub(crate) fn filter_ios_logs(reply: &mut Value, filter: &LogFilter, limit: usize, budget: usize) {
    let Some(lines) = reply["lines"].as_array().cloned() else {
        return;
    };
    let end = reply["cursor"].as_u64().unwrap_or(0);
    let underlying_more = reply["more"].as_bool().unwrap_or(false);
    let first_seq = if lines.is_empty() {
        end
    } else {
        end.saturating_sub((lines.len() - 1) as u64)
    };
    let mut kept = Vec::new();
    let mut used = 0usize;
    let mut last_kept = end;
    let mut more = underlying_more;
    for (idx, value) in lines.iter().enumerate() {
        let raw = value.as_str().unwrap_or_default();
        if !filter.matches_ios(raw) {
            continue;
        }
        if kept.len() >= limit {
            more = true;
            break;
        }
        let clipped = clip(raw, MAX_LOG_LINE);
        let cost = clipped.len() + 4;
        if used + cost > budget && !kept.is_empty() {
            more = true;
            break;
        }
        used += cost;
        last_kept = first_seq + idx as u64;
        kept.push(Value::String(clipped));
    }
    reply["lines"] = kept.into();
    if more && !underlying_more {
        reply["cursor"] = last_kept.into();
    } else if more {
        reply["cursor"] = last_kept.min(end).into();
    }
    reply["more"] = more.into();
}

/// Keeps a log answer under `budget` bytes: long lines are cut, and lines past
/// the budget are left for the next read, with the cursor moved back to match.
pub(crate) fn cap_logs(reply: &mut Value, budget: usize) {
    let Some(lines) = reply["lines"].as_array().cloned() else {
        return;
    };
    let mut kept = Vec::new();
    let mut used = 0;
    for line in &lines {
        let line = clip(line.as_str().unwrap_or_default(), MAX_LOG_LINE);
        used += line.len() + 4;
        if used > budget && !kept.is_empty() {
            break;
        }
        kept.push(Value::String(line));
    }
    let left = lines.len() - kept.len();
    reply["lines"] = kept.into();
    if left > 0 {
        if let Some(cursor) = reply["cursor"].as_u64() {
            reply["cursor"] = cursor.saturating_sub(left as u64).into();
        }
        reply["more"] = true.into();
    }
}

pub(crate) fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(limit).collect();
    clipped.push('…');
    clipped
}

const SYSTEM_URL_SCHEMES: [&str; 43] = [
    "http",
    "https",
    "about",
    "data",
    "file",
    "blob",
    "tel",
    "telprompt",
    "mailto",
    "sms",
    "mms",
    "facetime",
    "facetime-audio",
    "maps",
    "geo",
    "prefs",
    "app-prefs",
    "app-settings",
    "settings",
    "itms-apps",
    "itms-appss",
    "itms-services",
    "shortcuts",
    "calshow",
    "mobilenotes",
    "photos-redirect",
    "shoebox",
    "wallet",
    "clock-alarm",
    "clock-timer",
    "weather",
    "music",
    "podcasts",
    "books",
    "ibooks",
    "news",
    "applenews",
    "stocks",
    "home",
    "findmy",
    "x-web-search",
    "x-apple-reminderkit",
    "imessage",
];

pub(crate) fn is_custom_scheme(scheme: &str) -> bool {
    !scheme.is_empty() && !SYSTEM_URL_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str())
}

pub(crate) fn custom_url_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.trim().split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    let lower = scheme.to_ascii_lowercase();
    is_custom_scheme(&lower).then_some(lower)
}

pub(crate) fn duplicate_scheme_open_warning(
    scheme: &str,
    matching_bundle_ids: &[String],
    foreground_bundle_id: Option<&str>,
    foreground_app: &str,
) -> Option<String> {
    if matching_bundle_ids.len() < 2 {
        return None;
    }
    let opened = match foreground_bundle_id {
        Some(bundle_id) => format!("opened {bundle_id} in the foreground"),
        None if !foreground_app.is_empty() => format!("foreground app: \"{foreground_app}\""),
        None => "foreground app unknown".to_owned(),
    };
    Some(format!(
        "Multiple installed apps claim scheme '{scheme}://': {} ({opened}). Remove stale bundles with sim uninstall.",
        matching_bundle_ids.join(", ")
    ))
}

pub(crate) fn duplicate_scheme_install_warning(
    conflicts: &[(String, Vec<String>)],
) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }
    let parts: Vec<String> = conflicts
        .iter()
        .map(|(scheme, ids)| format!("'{scheme}://' ({})", ids.join(", ")))
        .collect();
    Some(format!(
        "Multiple installed apps claim custom URL scheme(s): {}. Deep links may open the wrong app; remove stale bundles with sim uninstall.",
        parts.join("; ")
    ))
}

pub(crate) fn unhandled_custom_url_scheme_error(
    url: &str,
    before: &Read,
    after: &Read,
    installed_handles: Option<bool>,
) -> Option<String> {
    let scheme = custom_url_scheme(url)?;
    if installed_handles == Some(true) {
        return None;
    }
    let on_springboard = |app: &str| app == HOME_SCREEN || app == SYSTEM;
    if !on_springboard(&after.app) {
        return None;
    }
    let alert_appeared =
        after.app == SYSTEM && non_status_bar_changed(&before.elements, &after.elements);
    if alert_appeared {
        return None;
    }
    if installed_handles == Some(false) || on_springboard(&before.app) {
        return Some(format!(
            "no installed app handles scheme '{scheme}://'; install the app first with sim install"
        ));
    }
    None
}
