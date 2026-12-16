use serde_json::{json, Value};

use crate::{pause, SimulatorManager};

use super::devices::{near_deadline, Device};
use super::screen::{
    distance, is_launching, line, quoted, read_screen, Element, Frame, Numbered, Read,
};
use super::typing::non_status_bar_changed;
use super::{EDGE, EMPTY_READS, LABEL_WAIT_READS, SAME_PLACE};

/// The points of a touch path, each with the given coordinates, from `params.points`.
pub(super) fn path(params: &Value, keys: &[&str]) -> Result<Vec<Vec<f64>>, String> {
    let points: Vec<Vec<f64>> = params["points"]
        .as_array()
        .ok_or("points is required")?
        .iter()
        .map(|point| {
            keys.iter()
                .map(|key| point[*key].as_f64())
                .collect::<Option<Vec<f64>>>()
        })
        .collect::<Option<_>>()
        .ok_or_else(|| format!("each point needs {}", keys.join(", ")))?;
    if points.len() < 2 {
        return Err("a path needs at least two points".into());
    }
    Ok(points)
}

/// The points of a path spread evenly over `duration` seconds, each with its time
/// `t`, so the finger or fingers go down on the first and lift on the last.
pub(crate) fn timed(
    points: &[Vec<f64>],
    duration: Option<f64>,
    point: impl Fn(&[f64]) -> Value,
) -> Vec<Value> {
    let step = duration.unwrap_or(0.5) / (points.len() - 1) as f64;
    points
        .iter()
        .enumerate()
        .map(|(index, coordinates)| {
            let mut timed = point(coordinates);
            if let Some(timed) = timed.as_object_mut() {
                timed.insert("t".to_owned(), (step * index as f64).into());
            }
            timed
        })
        .collect()
}

const POPOVER_DISMISS_REGION: &str = "PopoverDismissRegion";
const POPOVER_DISMISSED_NOTE: &str = "This tap dismissed an iPadOS popover overlay (PopoverDismissRegion) and likely did not activate the target underneath; tap again to trigger it.";
pub(super) const POPOVER_RETAPPED_NOTE: &str = "First tap dismissed an iPadOS popover overlay (PopoverDismissRegion), so the target was tapped again to activate it.";

const INTERACTIVE_ROLES: [&str; 17] = [
    "Button",
    "Link",
    "Cell",
    "CheckBox",
    "RadioButton",
    "Switch",
    "TextField",
    "SecureTextField",
    "SearchField",
    "TextView",
    "TextArea",
    "Tab",
    "MenuItem",
    "Slider",
    "Stepper",
    "PopUpButton",
    "DisclosureTriangle",
];

pub(super) enum TapIntent {
    Label(String, Element),
    Index(Element),
    Point((f64, f64), Option<Element>),
}

impl TapIntent {
    pub(super) fn targets_dismiss_region(&self) -> bool {
        match self {
            Self::Label(_, element) | Self::Index(element) => is_popover_dismiss_region(element),
            Self::Point(_, Some(element)) => is_popover_dismiss_region(element),
            Self::Point(_, None) => false,
        }
    }
}

pub(super) async fn send_tap(
    manager: &SimulatorManager,
    udid: &str,
    point: (f64, f64),
    duration: Option<f64>,
) -> Result<(), String> {
    let mut fields = json!({ "udid": udid, "x": point.0, "y": point.1 });
    if let (Some(duration), Some(fields)) = (duration, fields.as_object_mut()) {
        fields.insert("duration".to_owned(), duration.into());
    }
    manager.request("tap", fields).await?;
    Ok(())
}

fn is_popover_dismiss_region(element: &Element) -> bool {
    element.identifier == POPOVER_DISMISS_REGION
}

pub(super) fn popover_was_dismissed(before: &Read, after: &Read) -> bool {
    before.app == after.app
        && before.elements.iter().any(is_popover_dismiss_region)
        && !after.elements.iter().any(is_popover_dismiss_region)
}

pub(super) fn interactive_element_at(read: &Read, point: (f64, f64)) -> Option<&Element> {
    read.elements
        .iter()
        .zip(&read.frames)
        .filter(|(element, (x, y, width, height))| {
            !is_popover_dismiss_region(element)
                && !element.offscreen
                && element.enabled
                && INTERACTIVE_ROLES.contains(&element.role.as_str())
                && point.0 >= *x
                && point.0 <= *x + *width
                && point.1 >= *y
                && point.1 <= *y + *height
        })
        .min_by(|(_, a), (_, b)| (a.2 * a.3).total_cmp(&(b.2 * b.3)))
        .map(|(element, _)| element)
}

fn same_identity(a: &Element, b: &Element) -> bool {
    a.role == b.role && a.label == b.label && a.identifier == b.identifier
}

fn still_untriggered_target(before: &Element, after: &Element) -> bool {
    !is_popover_dismiss_region(after)
        && !after.offscreen
        && after.enabled
        && same_identity(before, after)
        && after.value == before.value
}

fn find_same_element<'a>(
    before_elements: &[Element],
    after_elements: &'a [Element],
    target: &Element,
) -> Option<&'a Element> {
    let matches: Vec<&Element> = after_elements
        .iter()
        .filter(|candidate| same_identity(candidate, target))
        .collect();
    if matches.len() == 1
        && before_elements
            .iter()
            .filter(|candidate| same_identity(candidate, target))
            .count()
            == 1
    {
        return matches.first().copied();
    }
    matches
        .into_iter()
        .map(|candidate| (candidate, distance(target.center, candidate.center)))
        .filter(|(_, apart)| *apart <= SAME_PLACE)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(candidate, _)| candidate)
}

pub(super) fn popover_retap_point(
    intent: &TapIntent,
    before: &Read,
    after: &Read,
) -> Option<(f64, f64)> {
    match intent {
        TapIntent::Label(label, before_el) => {
            let index = match_labelled_index(&after.elements, Some(&after.frames), label).ok()?;
            let after_el = after.elements.get(index)?;
            let point = after
                .frames
                .get(index)
                .copied()
                .map_or(after_el.center, |frame| visible_center(frame, after.size));
            still_untriggered_target(before_el, after_el).then_some(point)
        }
        TapIntent::Index(before_el) => {
            let after_el = find_same_element(&before.elements, &after.elements, before_el)?;
            still_untriggered_target(before_el, after_el).then_some(after_el.center)
        }
        TapIntent::Point(point, Some(before_el)) => {
            let after_el = interactive_element_at(after, *point)?;
            still_untriggered_target(before_el, after_el).then_some(*point)
        }
        TapIntent::Point(_, None) => None,
    }
}

pub(super) fn no_op_label_tap_note(
    intent: &TapIntent,
    point: (f64, f64),
    before: &Read,
    after: &Read,
) -> Option<String> {
    let TapIntent::Label(label, tapped) = intent else {
        return None;
    };
    if before.app != after.app || non_status_bar_changed(&before.elements, &after.elements) {
        return None;
    }
    if !tapped.enabled {
        return Some(format!(
            "Tapped disabled {} {} at ({}, {}) with no screen change.",
            tapped.role,
            quoted(&tapped.label),
            point.0,
            point.1
        ));
    }
    if INTERACTIVE_ROLES.contains(&tapped.role.as_str()) {
        return None;
    }
    let needle = label.to_lowercase();
    let candidate = after.elements.iter().find(|element| {
        element.enabled
            && !element.offscreen
            && INTERACTIVE_ROLES.contains(&element.role.as_str())
            && !same_identity(element, tapped)
            && (element.label.to_lowercase().contains(&needle)
                || element.identifier.eq_ignore_ascii_case(label))
    })?;
    Some(format!(
        "Tapped non-interactive {} {} at ({}, {}) with no screen change; try interactive {} {} at ({}, {}).",
        tapped.role,
        quoted(&tapped.label),
        point.0,
        point.1,
        candidate.role,
        quoted(&candidate.label),
        candidate.center.0,
        candidate.center.1
    ))
}

pub(super) fn popover_dismissed_note_for_tap(
    intent: &TapIntent,
    before: &Read,
    after: &Read,
    targeted_dismiss_region: bool,
) -> Option<&'static str> {
    if targeted_dismiss_region || !popover_was_dismissed(before, after) {
        return None;
    }
    let target_still_present = match intent {
        TapIntent::Label(_, before_el) | TapIntent::Index(before_el) => {
            find_same_element(&before.elements, &after.elements, before_el).is_some()
        }
        TapIntent::Point(_, Some(before_el)) => {
            find_same_element(&before.elements, &after.elements, before_el).is_some()
        }
        TapIntent::Point(_, None) => false,
    };
    target_still_present.then_some(POPOVER_DISMISSED_NOTE)
}

pub(super) async fn read_non_empty_screen(
    manager: &SimulatorManager,
    device: &Device,
) -> Result<Read, String> {
    let mut read = read_screen(manager, device).await?;
    for _ in 0..EMPTY_READS {
        if !read.elements.is_empty() || is_launching(&read) || near_deadline() {
            break;
        }
        pause(manager.steps().empty).await?;
        read = read_screen(manager, device).await?;
    }
    Ok(read)
}

pub(super) async fn resolve_label_tap(
    manager: &SimulatorManager,
    agent_id: &str,
    device: &Device,
    label: &str,
) -> Result<(Read, (f64, f64), Element), String> {
    let mut attempt = 0;
    loop {
        let before = read_screen(manager, device).await?;
        match match_labelled_index(&before.elements, Some(&before.frames), label) {
            Ok(index) => {
                let element = before
                    .elements
                    .get(index)
                    .ok_or("element is not on the screen now")?
                    .clone();
                let point = before
                    .frames
                    .get(index)
                    .copied()
                    .map_or(element.center, |frame| visible_center(frame, before.size));
                return Ok((before, point, element));
            }
            Err(failure @ (LabelMatchFailure::Missing | LabelMatchFailure::Offscreen))
                if attempt < LABEL_WAIT_READS && !near_deadline() =>
            {
                let _ = failure;
                attempt += 1;
                pause(manager.steps().settle).await?;
            }
            Err(failure) => {
                let numbered = manager.number(agent_id, &before.elements);
                return Err(label_error_message(failure, &numbered, label));
            }
        }
    }
}

fn frame_area((_, _, width, height): Frame) -> f64 {
    width * height
}

fn frame_contains(outer: Frame, inner: Frame) -> bool {
    const SLOP: f64 = 1.0;
    outer.0 - SLOP <= inner.0
        && outer.1 - SLOP <= inner.1
        && outer.0 + outer.2 + SLOP >= inner.0 + inner.2
        && outer.1 + outer.3 + SLOP >= inner.1 + inner.3
}

pub(super) fn visible_center(
    (x, y, width, height): Frame,
    screen: Option<(f64, f64)>,
) -> (f64, f64) {
    let Some((screen_width, screen_height)) = screen else {
        return ((x + width / 2.0).round(), (y + height / 2.0).round());
    };
    let left = x.max(0.0);
    let top = y.max(0.0);
    let right = (x + width).min(screen_width);
    let bottom = (y + height).min(screen_height);
    if right > left && bottom > top {
        (
            ((left + right) / 2.0).round(),
            ((top + bottom) / 2.0).round(),
        )
    } else {
        ((x + width / 2.0).round(), (y + height / 2.0).round())
    }
}

enum LabelMatchFailure {
    Missing,
    Offscreen,
    Ambiguous(Vec<usize>),
}

/// The element `name` labels or identifies. An exact label or identifier wins
/// over a partial label, and more than one equally good match is an error, so a
/// tap never lands on an element the agent did not mean.
#[cfg(all(test, unix))]
pub(crate) fn labelled(elements: &[Numbered], name: &str) -> Result<(f64, f64), String> {
    let raw: Vec<Element> = elements
        .iter()
        .map(|(_, element)| element.clone())
        .collect();
    match match_labelled_index(&raw, None, name) {
        Ok(index) => raw
            .get(index)
            .map(|element| element.center)
            .ok_or_else(|| "element is not on the screen now".into()),
        Err(failure) => Err(label_error_message(failure, elements, name)),
    }
}

fn match_labelled_index(
    elements: &[Element],
    frames: Option<&[Frame]>,
    name: &str,
) -> Result<usize, LabelMatchFailure> {
    let exact =
        |(_, element): &(usize, &Element)| element.label == name || element.identifier == name;
    let needle = name.to_lowercase();
    let partial = |(_, element): &(usize, &Element)| element.label.to_lowercase().contains(&needle);
    let mut matches: Vec<usize> = elements
        .iter()
        .enumerate()
        .filter(exact)
        .map(|(index, _)| index)
        .collect();
    if matches.is_empty() {
        matches = elements
            .iter()
            .enumerate()
            .filter(partial)
            .map(|(index, _)| index)
            .collect();
    }
    let reachable: Vec<usize> = matches
        .iter()
        .copied()
        .filter(|&index| {
            elements
                .get(index)
                .is_some_and(|element| !element.offscreen)
        })
        .collect();
    match reachable.as_slice() {
        [only] => return Ok(*only),
        [] if !matches.is_empty() => return Err(LabelMatchFailure::Offscreen),
        [] => return Err(LabelMatchFailure::Missing),
        _ => {}
    }
    let enabled: Vec<usize> = reachable
        .iter()
        .copied()
        .filter(|&index| elements.get(index).is_some_and(|element| element.enabled))
        .collect();
    let candidates = if !enabled.is_empty() {
        enabled
    } else {
        reachable
    };
    if let [only] = candidates.as_slice() {
        return Ok(*only);
    }
    let interactive: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&index| {
            elements
                .get(index)
                .is_some_and(|element| INTERACTIVE_ROLES.contains(&element.role.as_str()))
        })
        .collect();
    if let [only] = interactive.as_slice() {
        return Ok(*only);
    }
    let candidates = if !interactive.is_empty() {
        interactive
    } else {
        candidates
    };
    if let Some(frames) = frames {
        if let Some(&innermost) = candidates.iter().min_by(|&&a, &&b| {
            let area = |index: usize| frames.get(index).copied().map_or(f64::INFINITY, frame_area);
            area(a).total_cmp(&area(b))
        }) {
            if let Some(&target_frame) = frames.get(innermost) {
                let nested = candidates.iter().all(|&index| {
                    index == innermost
                        || frames
                            .get(index)
                            .copied()
                            .is_some_and(|outer| frame_contains(outer, target_frame))
                });
                if nested {
                    return Ok(innermost);
                }
            }
        }
    }
    Err(LabelMatchFailure::Ambiguous(candidates))
}

fn label_error_message(failure: LabelMatchFailure, elements: &[Numbered], name: &str) -> String {
    match failure {
        LabelMatchFailure::Offscreen => {
            format!("\"{name}\" is off the screen; scroll it into view, then tap it")
        }
        LabelMatchFailure::Missing => format!(
            "no element on screen is labelled \"{name}\"; it may be scrolled out of view, so scroll and read the screen again"
        ),
        LabelMatchFailure::Ambiguous(indices) => {
            let listed: Vec<String> = indices
                .iter()
                .take(5)
                .filter_map(|&index| elements.get(index).map(line))
                .collect();
            format!(
                "{} elements match \"{name}\": {}; tap one by its number",
                indices.len(),
                listed.join("; ")
            )
        }
    }
}

/// Where to tap: an element by its number, or a point.
#[cfg(all(test, unix))]
pub(crate) fn tap_point(
    elements: &[Numbered],
    index: Option<u64>,
    x: Option<f64>,
    y: Option<f64>,
) -> Result<(f64, f64), String> {
    tap_target(elements, index, x, y).map(|(point, _)| point)
}

pub(super) fn tap_target(
    elements: &[Numbered],
    index: Option<u64>,
    x: Option<f64>,
    y: Option<f64>,
) -> Result<((f64, f64), Option<&Element>), String> {
    if let Some(index) = index {
        let (_, element) = elements
            .iter()
            .find(|(number, _)| *number as u64 == index)
            .ok_or_else(|| {
                format!("element {index} is not on the screen now; the screen changed since you read it, so read it again with sim state")
            })?;
        if element.offscreen {
            return Err(format!(
                "element {index} is off the screen; scroll it into view, then read again"
            ));
        }
        return Ok((element.center, Some(element)));
    }
    match (x, y) {
        (Some(x), Some(y)) => Ok(((x, y), None)),
        _ => Err("give an element number, a label, or both x and y".into()),
    }
}

pub(crate) fn edge_warning(screen: Option<(f64, f64)>, from: (f64, f64)) -> Option<String> {
    let (width, height) = screen?;
    let edge = if from.1 >= height - EDGE {
        "bottom"
    } else if from.1 <= EDGE {
        "top"
    } else if from.0 <= EDGE {
        "left"
    } else if from.0 >= width - EDGE {
        "right"
    } else {
        return None;
    };
    Some(format!(
        "the swipe started at the {edge} edge, which the system treats as a gesture (home, back, notifications or Control Center) rather than scrolling"
    ))
}
