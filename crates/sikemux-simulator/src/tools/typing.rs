use serde_json::Value;

use crate::{pause, SimulatorManager};

use super::devices::{near_deadline, Device};
use super::screen::{read_screen, readable, Element, Read, TextFieldState};
use super::{KEYBOARD_READS, STATUS_BAR_HEIGHT, TEXT_CHUNK};

pub(super) const NOT_TYPED: &str = "The text did not reach a field: no text field's value changed. Tap the field to focus it, then type again.";

const TEXT_ROLES: [&str; 5] = [
    "TextField",
    "SecureTextField",
    "SearchField",
    "TextView",
    "TextArea",
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TypeStep {
    Text(String),
    Key(&'static str),
}

/// Splits `text` into bounded printable chunks and explicit hardware key presses so
/// line endings, Tab, Backspace, and `submit` trigger real key events on both iOS and Android.
pub(crate) fn type_steps(text: &str, submit: bool) -> Vec<TypeStep> {
    let mut steps = Vec::new();
    let mut chunk = String::new();
    let mut chunk_len = 0usize;
    let flush = |steps: &mut Vec<TypeStep>, chunk: &mut String, chunk_len: &mut usize| {
        if !chunk.is_empty() {
            steps.push(TypeStep::Text(std::mem::take(chunk)));
            *chunk_len = 0;
        }
    };
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                flush(&mut steps, &mut chunk, &mut chunk_len);
                steps.push(TypeStep::Key("Enter"));
            }
            '\n' => {
                flush(&mut steps, &mut chunk, &mut chunk_len);
                steps.push(TypeStep::Key("Enter"));
            }
            '\t' => {
                flush(&mut steps, &mut chunk, &mut chunk_len);
                steps.push(TypeStep::Key("Tab"));
            }
            '\u{8}' => {
                flush(&mut steps, &mut chunk, &mut chunk_len);
                steps.push(TypeStep::Key("Backspace"));
            }
            other => {
                chunk.push(other);
                chunk_len += 1;
                if chunk_len >= TEXT_CHUNK {
                    flush(&mut steps, &mut chunk, &mut chunk_len);
                }
            }
        }
    }
    flush(&mut steps, &mut chunk, &mut chunk_len);
    if submit {
        steps.push(TypeStep::Key("Enter"));
    }
    steps
}

pub(crate) fn trailing_escaped_newline(text: &str) -> bool {
    let Some(prefix) = text.strip_suffix('n') else {
        return false;
    };
    let backslashes = prefix.chars().rev().take_while(|&c| c == '\\').count();
    backslashes % 2 == 1
}

pub(super) fn has_trait(element: &Value, name: &str) -> bool {
    element["traits"]
        .as_array()
        .is_some_and(|traits| traits.iter().any(|trait_| trait_ == name))
}

fn value_text(element: &Value) -> String {
    match element.get("value") {
        Some(Value::String(text)) => readable(text),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn text_fields_from(elements: &[&Value]) -> Vec<TextFieldState> {
    elements
        .iter()
        .filter_map(|element| {
            let role = element
                .get("type")
                .and_then(Value::as_str)
                .map(readable)
                .unwrap_or_default();
            if !TEXT_ROLES.contains(&role.as_str()) && !has_trait(element, "TextEntry") {
                return None;
            }
            let frame = &element["frame"];
            let (Some(width), Some(height)) = (frame["width"].as_f64(), frame["height"].as_f64())
            else {
                return None;
            };
            if width <= 0.0 || height <= 0.0 {
                return None;
            }
            let text_field = |key: &str| {
                element
                    .get(key)
                    .and_then(Value::as_str)
                    .map(readable)
                    .unwrap_or_default()
            };
            let focused = element.get("focused").and_then(Value::as_bool) == Some(true)
                || has_trait(element, "IsEditing");
            Some(TextFieldState {
                identifier: text_field("identifier"),
                label: text_field("label"),
                value: value_text(element),
                focused,
                secure: role == "SecureTextField",
            })
        })
        .collect()
}

fn expected_typed(raw: &str) -> String {
    let mut out = String::new();
    for character in raw.chars() {
        match character {
            '\u{8}' => {
                out.pop();
            }
            '\r' | '\n' | '\t' => {}
            other if !other.is_control() => out.push(other),
            _ => {}
        }
    }
    readable(&out)
}

pub(super) fn non_status_bar_changed(before: &[Element], after: &[Element]) -> bool {
    fn body(elements: &[Element]) -> Vec<&Element> {
        elements
            .iter()
            .filter(|element| element.center.1 >= STATUS_BAR_HEIGHT)
            .collect()
    }
    body(before) != body(after)
}

/// Whether typing reached a text field.
/// A screen without text fields, such as a game drawing its own, cannot tell and counts as typed.
/// On iOS, an empty UITextField reports its placeholder as AXValue, so typing text equal to that
/// placeholder leaves AXValue unchanged; we accept that only when focus, the active keyboard,
/// or a non-status-bar UI change confirms delivery.
pub(crate) fn landed(
    before_keyboard: bool,
    before: &Read,
    after: &Read,
    raw: &str,
    submitted: bool,
) -> bool {
    fn values(read: &Read) -> Vec<(&str, &str, &str)> {
        read.text_fields
            .iter()
            .map(|field| {
                (
                    field.identifier.as_str(),
                    field.label.as_str(),
                    field.value.as_str(),
                )
            })
            .collect()
    }
    let (was, now) = (values(before), values(after));
    if (was.is_empty() && now.is_empty()) || was != now {
        return true;
    }
    let any_focused = before
        .text_fields
        .iter()
        .chain(&after.text_fields)
        .any(|field| field.focused);
    let ui_changed = non_status_bar_changed(&before.elements, &after.elements);
    if submitted && (any_focused || before_keyboard) && ui_changed {
        return true;
    }
    let expected = expected_typed(raw);
    if expected.is_empty() {
        return false;
    }
    before
        .text_fields
        .iter()
        .zip(&after.text_fields)
        .any(|(was, now)| {
            if now.value != expected {
                return false;
            }
            let focused = was.focused || now.focused;
            if any_focused {
                focused
            } else {
                before_keyboard || ui_changed
            }
        })
}

/// Non-fatal readback warning when a single non-secure text field changed on a non-submitted
/// `sim type` and read back a shorter subsequence missing at least one alphanumeric character.
pub(crate) fn dropped_text_warning(
    before: &Read,
    after: &Read,
    raw: &str,
    submitted: bool,
) -> Option<String> {
    if submitted || raw.contains('\u{8}') || raw.contains('\t') {
        return None;
    }
    let expected = expected_typed(raw);
    if expected.chars().count() < 2 {
        return None;
    }
    let mut changed = before
        .text_fields
        .iter()
        .zip(&after.text_fields)
        .filter(|(was, now)| {
            was.identifier == now.identifier && was.label == now.label && was.value != now.value
        });
    let (was, now) = changed.next()?;
    if changed.next().is_some() || now.secure || now.value.contains('•') {
        return None;
    }
    let entered = if !was.value.is_empty() {
        now.value
            .strip_prefix(&was.value)
            .filter(|suffix| !suffix.is_empty())
            .unwrap_or(now.value.as_str())
    } else {
        now.value.as_str()
    };
    if entered.is_empty() || entered.chars().count() >= expected.chars().count() {
        return None;
    }
    if !is_subsequence_missing_alnum(entered, &expected) {
        return None;
    }
    Some(format!(
        "typed \"{expected}\" but the field reads \"{entered}\" (a character may have been dropped)"
    ))
}

fn is_subsequence_missing_alnum(actual: &str, expected: &str) -> bool {
    let mut actual_chars = actual.chars().peekable();
    let mut missing_alnum = false;
    for expected_char in expected.chars() {
        if actual_chars
            .peek()
            .is_some_and(|actual_char| actual_char.eq_ignore_ascii_case(&expected_char))
        {
            actual_chars.next();
        } else if expected_char.is_ascii_alphanumeric() {
            missing_alnum = true;
        }
    }
    actual_chars.peek().is_none() && missing_alnum
}

/// The screen once iOS's own keyboard has left it. It starts leaving a second
/// or more after the key that sends it away, longer than two reads take.
pub(super) async fn keyboard_gone(
    manager: &SimulatorManager,
    device: &Device,
    mut latest: Read,
) -> Result<Read, String> {
    for _ in 0..KEYBOARD_READS {
        if !latest.keyboard || near_deadline() {
            break;
        }
        pause(manager.steps().settle).await?;
        latest = read_screen(manager, device).await?;
    }
    Ok(latest)
}
