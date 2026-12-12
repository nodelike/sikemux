use std::collections::HashMap;
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::android::is_android;
use crate::{checkpoint, pause, SimulatorManager};

use super::apps::{clip, frontmost_bundle_id, frontmost_pid};
use super::devices::{attached, near_deadline, Device};
use super::typing::{has_trait, text_fields_from};
use super::{
    CHANGE_READS, EMPTY_READS, MAX_ELEMENTS, MAX_REMOVED, MAX_TEXT, NO_APP_IN_FRONT, NO_APP_WAIT,
    SAME_PLACE, SETTLE_READS, STATUS_BAR_HEIGHT, TURN_READS,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Element {
    pub role: String,
    pub label: String,
    pub value: String,
    pub identifier: String,
    pub enabled: bool,
    pub center: (f64, f64),
    /// Scrolled out of view, or under the screen's edge, so it cannot be tapped.
    pub offscreen: bool,
}

/// An element with the number an agent refers to it by.
pub(crate) type Numbered = (usize, Element);

/// A frame in device points: `(x, y, width, height)`.
pub(crate) type Frame = (f64, f64, f64, f64);

/// One accessibility read: the frontmost app, its elements, the size of the
/// app's window, which follows the app when it turns, whether iOS's own
/// keyboard is on screen, and its text fields with focus metadata.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Read {
    pub app: String,
    pub pid: Option<i64>,
    pub bundle_id: Option<String>,
    pub elements: Vec<Element>,
    pub frames: Vec<Frame>,
    pub size: Option<(f64, f64)>,
    pub keyboard: bool,
    pub text_fields: Vec<TextFieldState>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextFieldState {
    pub identifier: String,
    pub label: String,
    pub value: String,
    pub focused: bool,
    pub secure: bool,
}

/// Gives each element a number that stays with it from read to read. An
/// element that is still on screen keeps its number; one that appears takes
/// a number never used before, so a number from an earlier read either
/// reaches the same element or is not on the screen at all.
#[derive(Clone, Debug, Default)]
pub(crate) struct Numbering {
    next: usize,
    known: Vec<Numbered>,
}

impl Numbering {
    pub fn assign(&mut self, elements: &[Element]) -> Vec<Numbered> {
        let key = |element: &Element| {
            (
                element.role.clone(),
                element.label.clone(),
                element.identifier.clone(),
            )
        };
        let mut taken = vec![false; self.known.len()];
        let mut numbered = Vec::with_capacity(elements.len());
        for element in elements {
            let wanted = key(element);
            let candidates: Vec<usize> = (self.known.iter().zip(&taken).enumerate())
                .filter(|(_, ((_, known), taken))| !**taken && key(known) == wanted)
                .map(|(index, _)| index)
                .collect();
            let alone = candidates.len() == 1
                && elements.iter().filter(|other| key(other) == wanted).count() == 1
                && self
                    .known
                    .iter()
                    .filter(|(_, other)| key(other) == wanted)
                    .count()
                    == 1;
            let chosen = if alone {
                candidates.first().copied()
            } else {
                candidates
                    .into_iter()
                    .filter_map(|index| {
                        let (_, known) = self.known.get(index)?;
                        Some((index, distance(known.center, element.center)))
                    })
                    .filter(|(_, apart)| *apart <= SAME_PLACE)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(index, _)| index)
            };
            let kept = chosen.and_then(|index| {
                *taken.get_mut(index)? = true;
                self.known.get(index).map(|(number, _)| *number)
            });
            let number = match kept {
                Some(number) => number,
                None => {
                    self.next += 1;
                    self.next - 1
                }
            };
            numbered.push((number, element.clone()));
        }
        self.known = numbered.clone();
        numbered
    }
}

pub(super) fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Reads the screen, looking again while no app is in front, as happens while one
/// opens or leaves: on a busy device that has been seen to last well over ten seconds.
pub(super) async fn read_screen(
    manager: &SimulatorManager,
    device: &Device,
) -> Result<Read, String> {
    let started = Instant::now();
    let reply = loop {
        match manager
            .request("tree", json!({ "udid": device.udid }))
            .await
        {
            Err(error)
                if error.contains(NO_APP_IN_FRONT)
                    && started.elapsed() < NO_APP_WAIT
                    && !near_deadline() =>
            {
                pause(manager.steps().settle).await?;
            }
            reply => break reply?,
        }
    };
    let size = app_size(&reply).or(device.screen);
    let (app, elements, frames) = screen_from(&reply, size);
    let pid = frontmost_pid(&reply);
    let bundle_id = frontmost_bundle_id(&reply);
    let elements_read = reply.get("elements").map(flattened).unwrap_or_default();
    let keyboard = elements_read
        .iter()
        .any(|element| has_trait(element, "KeyboardKey"));
    let text_fields = text_fields_from(&elements_read);
    Ok(Read {
        app,
        pid,
        bundle_id,
        elements,
        frames,
        size,
        keyboard,
        text_fields,
    })
}

/// The size of the frontmost app's window, which turns with the app, and stays
/// upright for an app that only runs upright.
pub(crate) fn app_size(reply: &Value) -> Option<(f64, f64)> {
    let frame = &reply["elements"]
        .as_array()?
        .iter()
        .find(|element| element["type"] == "Application")?["frame"];
    let size = frame["width"].as_f64().zip(frame["height"].as_f64())?;
    (size.0 > 0.0 && size.1 > 0.0).then_some(size)
}

/// Waits for a turn to finish: for the app in front to report its turned shape, when the turn
/// changes it, then for the picture on screen to stop moving. A busy device can start the turn
/// late, and a touch sent before the screen has come round is dropped.
pub(super) async fn turned(
    manager: &SimulatorManager,
    device: &Device,
    before: Option<(f64, f64)>,
    wide: bool,
) -> Result<(), String> {
    if before.is_some_and(|(width, height)| (width > height) != wide) {
        for _ in 0..TURN_READS {
            let size = read_screen(manager, device).await?.size;
            if near_deadline() || size.is_some_and(|(width, height)| (width > height) == wide) {
                break;
            }
            pause(manager.steps().turn).await?;
        }
    }
    let mut last = None;
    for _ in 0..TURN_READS {
        if near_deadline() {
            break;
        }
        let shot = manager
            .request(
                "screenshot",
                json!({ "udid": device.udid, "format": "jpeg", "pointSize": true }),
            )
            .await?;
        let picture = shot.get("jpeg").cloned().unwrap_or_default();
        if last.as_ref() == Some(&picture) {
            break;
        }
        last = Some(picture);
        pause(manager.steps().turn).await?;
    }
    Ok(())
}

/// Reads the screen until two reads agree, so an animation has finished before
/// the agent is told what is on screen. After an action it first waits for the
/// screen to change from `before`, because an app can take a moment to start
/// leaving and would otherwise read as settled on its way out. An app's blank
/// launch screen is waited out for as long as the call allows, since a busy
/// device can take most of that to open an app. Near the call's deadline it
/// answers with what it has.
pub(super) async fn settled_state(
    manager: &SimulatorManager,
    agent_id: &str,
    before: Option<Read>,
    report: Report,
) -> Result<Value, String> {
    settled_state_with_read(manager, agent_id, before, report)
        .await
        .map(|(state, _)| state)
}

pub(super) async fn settled_state_with_read(
    manager: &SimulatorManager,
    agent_id: &str,
    before: Option<Read>,
    report: Report,
) -> Result<(Value, Read), String> {
    let device = attached(manager, agent_id)?;
    let latest = settle_read(manager, &device, before.as_ref()).await?;
    finish_state(manager, agent_id, &device, latest, report).await
}

pub(super) async fn settle_read(
    manager: &SimulatorManager,
    device: &Device,
    before: Option<&Read>,
) -> Result<Read, String> {
    let steps = manager.steps();
    let mut latest = read_screen(manager, device).await?;
    if let Some(before) = before {
        let change_started = Instant::now();
        for _ in 0..CHANGE_READS {
            if &latest != before
                || near_deadline()
                || change_started.elapsed() >= steps.change_budget
            {
                break;
            }
            pause(steps.settle).await?;
            latest = read_screen(manager, device).await?;
        }
    }
    let android = is_android(&device.udid);
    let retry_empty = |read: &Read| {
        !android
            && read.elements.is_empty()
            && !is_launching(read)
            && before.is_none_or(|before| !before.elements.is_empty() || before.app != read.app)
    };
    let settle_started = Instant::now();
    let mut reads = 1;
    let mut empty_reads = 0;
    while !near_deadline() {
        let step = if retry_empty(&latest) && empty_reads < EMPTY_READS {
            steps.empty
        } else {
            steps.settle
        };
        pause(step).await?;
        let next = read_screen(manager, device).await?;
        let opening = is_launching(&next);
        let waiting_empty = retry_empty(&next) && {
            empty_reads += 1;
            empty_reads < EMPTY_READS
        };
        let settled = next == latest && !opening && !waiting_empty;
        latest = next;
        reads += 1;
        if settled
            || (!opening
                && !waiting_empty
                && (reads >= SETTLE_READS || settle_started.elapsed() >= steps.settle_budget))
        {
            break;
        }
    }
    checkpoint()?;
    Ok(latest)
}

pub(super) async fn finish_state(
    manager: &SimulatorManager,
    agent_id: &str,
    device: &Device,
    latest: Read,
    report: Report,
) -> Result<(Value, Read), String> {
    let numbered = manager.number(agent_id, &latest.elements);
    let previous = manager.last_read(agent_id);
    let mut state = Map::new();
    state.insert(
        "device".to_owned(),
        format!("{} ({})", device.name, device.os).into(),
    );
    state.insert("app".to_owned(), latest.app.clone().into());
    match (report, previous) {
        (Report::Outcome, _) => {}
        (Report::Changes, Some((previous_app, previous))) if previous_app == latest.app => {
            let (changed, removed) = changes(&previous, &numbered);
            let changes = if changed.is_empty() && removed.is_empty() {
                "none".into()
            } else {
                json!({ "elements": changed, "removed": removed })
            };
            state.insert("changes".to_owned(), changes);
        }
        _ => {
            state.insert("elements".to_owned(), element_lines(&numbered).into());
        }
    }
    if let Some((width, height)) = latest.size {
        state.insert(
            "screen".to_owned(),
            json!({ "width": width, "height": height }),
        );
    }
    if is_android(&device.udid) {
        if let Some(warning) = manager.android().take_runtime_warning(&device.udid) {
            state.insert("warning".to_owned(), warning.into());
        }
    }
    if !matches!(report, Report::Outcome) {
        manager.remember_read(agent_id, latest.app.clone(), numbered);
    }
    Ok((Value::Object(state), latest))
}

/// How much an acting tool says about the screen afterwards, as the browser's tools do.
#[derive(Clone, Copy)]
pub(crate) enum Report {
    /// What appeared, changed or went away since the agent's last read of this app.
    Changes,
    /// Only the device and the frontmost app, for a run of steps checked afterwards.
    Outcome,
    Full,
}

pub(super) fn report(params: &Value) -> Result<Report, String> {
    match params.get("report").and_then(Value::as_str) {
        None | Some("changes") => Ok(Report::Changes),
        Some("outcome") => Ok(Report::Outcome),
        Some("full") => Ok(Report::Full),
        Some(other) => Err(format!(
            "report must be changes, outcome or full, not {other}"
        )),
    }
}

/// The lines of elements that are new or changed since `previous`, and of those that went away.
pub(crate) fn changes(previous: &[Numbered], next: &[Numbered]) -> (Vec<String>, Vec<String>) {
    let before: HashMap<usize, &Element> = previous
        .iter()
        .map(|(number, element)| (*number, element))
        .collect();
    let changed: Vec<Numbered> = next
        .iter()
        .filter(|(number, element)| before.get(number) != Some(&element))
        .cloned()
        .collect();
    let mut changed_lines: Vec<String> = changed.iter().take(MAX_ELEMENTS).map(line).collect();
    if changed.len() > MAX_ELEMENTS {
        changed_lines.push(format!(
            "… {} more changed; call sim state to read them all",
            changed.len() - MAX_ELEMENTS
        ));
    }
    let after: std::collections::HashSet<usize> = next.iter().map(|(number, _)| *number).collect();
    let gone: Vec<String> = previous
        .iter()
        .filter(|(number, _)| !after.contains(number))
        .map(|numbered| {
            let line = line(numbered);
            line.split_once(' ')
                .map_or(line.clone(), |(_, rest)| rest.to_owned())
        })
        .collect();
    let mut removed: Vec<String> = gone.iter().take(MAX_REMOVED).cloned().collect();
    if gone.len() > MAX_REMOVED {
        removed.push(format!("… {} more went away", gone.len() - MAX_REMOVED));
    }
    (changed_lines, removed)
}

/// What iOS itself draws, rather than an app, is the home screen when its app icons are
/// showing, and otherwise an alert, Control Center, the lock screen or a launch screen.
pub(super) const HOME_SCREEN: &str = "Home Screen";
pub(super) const SYSTEM: &str = "System";

/// An app on its way in shows a blank launch screen that no app owns yet, so
/// nothing but the status bar can be read.
pub(crate) fn launching(screen: &(String, Vec<Element>)) -> bool {
    let (app, elements) = screen;
    app == SYSTEM
        && elements
            .iter()
            .all(|element| element.center.1 < STATUS_BAR_HEIGHT)
}

pub(super) fn is_launching(read: &Read) -> bool {
    read.app == SYSTEM
        && read
            .elements
            .iter()
            .all(|element| element.center.1 < STATUS_BAR_HEIGHT)
}

/// The frontmost app's name and its elements, from one accessibility read.
pub(crate) fn elements_from(reply: &Value, screen: Option<(f64, f64)>) -> (String, Vec<Element>) {
    let (app, elements, _) = screen_from(reply, screen);
    (app, elements)
}

pub(crate) fn screen_from(
    reply: &Value,
    screen: Option<(f64, f64)>,
) -> (String, Vec<Element>, Vec<Frame>) {
    let mut app = String::new();
    let mut elements = Vec::new();
    let mut frames = Vec::new();
    let mut app_icons = false;
    for value in flattened(&reply["elements"]) {
        app_icons |= value["traits"]
            .as_array()
            .is_some_and(|traits| traits.iter().any(|trait_| trait_ == "LaunchIcon"));
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(readable)
                .unwrap_or_default()
        };
        let role = text("type");
        if role == "Application" {
            app = text("label");
            continue;
        }
        let frame = &value["frame"];
        let (Some(x), Some(y), Some(width), Some(height)) = (
            frame["x"].as_f64(),
            frame["y"].as_f64(),
            frame["width"].as_f64(),
            frame["height"].as_f64(),
        ) else {
            continue;
        };
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        let label = text("label");
        let value_text = match value.get("value") {
            Some(Value::String(text)) => readable(text),
            Some(Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        if label.is_empty() && value_text.is_empty() && role == "GenericElement" {
            continue;
        }
        frames.push((x, y, width, height));
        elements.push(Element {
            role,
            label,
            value: value_text,
            identifier: text("identifier"),
            enabled: value
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            center: ((x + width / 2.0).round(), (y + height / 2.0).round()),
            offscreen: screen.is_some_and(|(screen_width, screen_height)| {
                let (center_x, center_y) = (x + width / 2.0, y + height / 2.0);
                center_x < 0.0
                    || center_y < 0.0
                    || center_x > screen_width
                    || center_y > screen_height
            }),
        });
    }
    if app.is_empty() {
        app = if app_icons { HOME_SCREEN } else { SYSTEM }.to_owned();
    }
    (app, elements, frames)
}

/// Every element of a read and those inside it, in the order a person reads them.
fn flattened(elements: &Value) -> Vec<&Value> {
    let mut all = Vec::new();
    for element in elements.as_array().into_iter().flatten() {
        all.push(element);
        all.extend(flattened(&element["children"]));
    }
    all
}

/// Text as a person reads it: without the invisible marks that set reading
/// direction, which Safari puts around an address.
pub(super) fn readable(text: &str) -> String {
    text.chars()
        .filter(|character| !matches!(character, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .collect::<String>()
        .trim()
        .to_owned()
}

pub(super) fn quoted(text: &str) -> String {
    format!(
        "\"{}\"",
        clip(text, MAX_TEXT)
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

/// One element's line: `3 Button "General" at (201, 418)`.
pub(super) fn line((number, element): &Numbered) -> String {
    let mut line = format!("{number} {}", element.role);
    if !element.label.is_empty() {
        line.push_str(&format!(" {}", quoted(&element.label)));
    }
    if !element.value.is_empty() && element.value != element.label {
        line.push_str(&format!(" value={}", quoted(&element.value)));
    }
    if !element.identifier.is_empty() && element.identifier != element.label {
        line.push_str(&format!(" id={}", quoted(&element.identifier)));
    }
    if !element.enabled {
        line.push_str(" [disabled]");
    }
    if element.offscreen {
        line.push_str(" [offscreen]");
    }
    line.push_str(&format!(" at ({}, {})", element.center.0, element.center.1));
    line
}

/// One line per element, at most [`MAX_ELEMENTS`] of them.
pub(crate) fn element_lines(elements: &[Numbered]) -> Vec<String> {
    let mut lines: Vec<String> = elements.iter().take(MAX_ELEMENTS).map(line).collect();
    if elements.len() > MAX_ELEMENTS {
        lines.push(format!(
            "… {} more; tap by label to reach them",
            elements.len() - MAX_ELEMENTS
        ));
    }
    lines
}
