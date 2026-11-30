//! What a driver and the chat's feed both name.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How far into its agent CLI's own record of a session a chat's history reaches, so a resume
/// replays only what the CLI added since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reach {
    /// The length of a transcript file.
    Bytes(u64),
    /// The latest turn of a thread.
    Turn(String),
}

/// Reads further back into an agent CLI's own record of a session than the chat holds, a part
/// at a time: the updates it tells, oldest first, until nothing earlier is left.
pub type Earlier = Box<dyn FnMut() -> Result<Option<Vec<(String, Value)>>, String> + Send>;

const MAX_TITLE_CHARS: usize = 256;

/// A title as the chat shows it: one line of bounded length without markdown's marks or the
/// `[Image #n]` tags that stand for attached pictures, or none when blank. Text that is only a
/// code block keeps its characters.
pub fn title(text: &str) -> Option<String> {
    let text = &without_image_tags(text);
    if sikemux_fold::is_envelope_title(text) {
        return None;
    }
    let words = sikemux_markdown::words(text);
    let text = if words.trim().is_empty() {
        text
    } else {
        &words
    };
    let title: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect();
    (!title.is_empty() && !sikemux_fold::is_envelope_title(&title)).then_some(title)
}

pub fn without_image_tags(text: &str) -> String {
    const OPEN: &str = "[Image #";
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(OPEN) {
        kept.push_str(before);
        let past_digits = after.trim_start_matches(|c: char| c.is_ascii_digit());
        match past_digits.strip_prefix(']') {
            Some(past_tag) if past_digits.len() < after.len() => rest = past_tag,
            _ => {
                kept.push_str(OPEN);
                rest = after;
            }
        }
    }
    kept.push_str(rest);
    kept
}

#[cfg(test)]
mod tests {
    use super::title;

    #[test]
    fn title_rejects_internal_envelopes_and_keeps_normal_titles() {
        assert_eq!(
            title(
                r#"<agent-message from="@Chief" agent-id="agent-1" cli="antigravity" note="...">"#
            ),
            None
        );
        assert_eq!(
            title("  \n<agent-message from=\"@Chief\">\nFix the bug\n</agent-message>"),
            None
        );
        assert_eq!(
            title("[Image #1] <agent-message from=\"@Chief\">Fix</agent-message>"),
            None
        );
        assert_eq!(
            title("<question-answer asker=\"@Kishore\">Yes</question-answer>"),
            None
        );
        assert_eq!(title("<USER_REQUEST>\nFix it\n</USER_REQUEST>"), None);
        assert_eq!(
            title("Fix <agent-message> leak in tab rail").as_deref(),
            Some("Fix <agent-message> leak in tab rail")
        );
        assert_eq!(
            title("Agent-message folding for worker reports").as_deref(),
            Some("Agent-message folding for worker reports")
        );
    }
}
