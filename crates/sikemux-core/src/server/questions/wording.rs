use std::sync::LazyLock;

use regex::Regex;
use sikemux_view::calls::{strip_option_prefix, CallOption};

use super::{clipped, MAX_DETAIL_CHARS};

/// A line or sentence that opens with "Pick:" or "Against:", bold or not.
static MARKER: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the pattern is a constant")]
    Regex::new(
        r#"(?im)(?:^[ \t]*(?:[-*][ \t]+)?|[.?!][)"'”*]*[ \t]+)(?P<mark>(?P<open>\*\*)?(?:(?P<pick>(?:recommended )?pick)|(?:strongest )?point against|against(?: it)?|downside)(?P<inner>\*\*)?:(?P<outer>\*\*)?[ \t]*)"#,
    )
    .expect("the marker pattern is valid")
});

/// An asker's words as a call shows them: what it asks, what led to it, and the case against.
#[derive(Debug, PartialEq)]
pub(super) struct Wording {
    pub(super) question: String,
    pub(super) context: Option<String>,
    pub(super) against: Option<String>,
}

impl Wording {
    pub(super) fn whole(text: &str) -> Self {
        Self {
            question: text.to_owned(),
            context: None,
            against: None,
        }
    }

    /// Splits `text`, moving the reason it gives for its pick onto that option.
    pub(super) fn of(text: &str, options: &mut [CallOption], pick: Option<&str>) -> Self {
        let picked = options
            .iter()
            .position(|option| Some(option.id.as_str()) == pick);
        let mut rest = String::new();
        let mut why = Vec::new();
        let mut against = Vec::new();
        let mut kept_to = 0;
        let marks: Vec<_> = MARKER.captures_iter(text).collect();
        for (ix, found) in marks.iter().enumerate() {
            let Some(mark) = found.name("mark") else {
                continue;
            };
            let is_pick = found.name("pick").is_some();
            if is_pick && picked.is_none() {
                continue;
            }
            let after = text.get(mark.end()..).unwrap_or_default();
            let line_end = mark.end() + after.find('\n').unwrap_or(after.len());
            let end = (marks.get(ix + 1))
                .and_then(|next| next.name("mark"))
                .map_or(line_end, |next| next.start().min(line_end));
            let words = text.get(mark.end()..end).unwrap_or_default().trim();
            if words.is_empty() {
                continue;
            }
            let bold_runs_on = found.name("open").is_some()
                && found.name("inner").is_none()
                && found.name("outer").is_none();
            let words = if bold_runs_on {
                format!("**{words}")
            } else {
                words.to_owned()
            };
            if is_pick {
                why.push(words);
            } else {
                against.push(words);
            }
            rest.push_str(text.get(kept_to..mark.start()).unwrap_or_default());
            kept_to = end;
        }
        rest.push_str(text.get(kept_to..).unwrap_or_default());

        let (question, context) = question_and_context(&rest);
        if question.is_empty() {
            return Self::whole(text);
        }
        if let Some((ix, option)) = picked.and_then(|ix| Some((ix, options.get_mut(ix)?))) {
            if option.detail.is_none() {
                option.detail = reason(ix, &option.label, &why.join(" "));
            }
        }
        Self {
            question,
            context,
            against: (!against.is_empty()).then(|| against.join("\n\n")),
        }
    }
}

/// The first sentence, and what follows it.
fn question_and_context(text: &str) -> (String, Option<String>) {
    let text = text.trim();
    let (line, below) = text.split_once('\n').unwrap_or((text, ""));
    let line = line.trim_end();
    let (first, more) = match sikemux_markdown::first_sentence_end(line) {
        Some(end) => line.split_at(end),
        None => (line, ""),
    };
    let context = [more.trim(), below.trim_matches(['\n', '\r']).trim_end()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (
        first.trim_end().to_owned(),
        (!context.is_empty()).then_some(context),
    )
}

/// Why the option is picked, without saying its label again.
fn reason(index: usize, label: &str, why: &str) -> Option<String> {
    let plain = sikemux_markdown::words(why);
    let plain = strip_option_prefix(index, plain.trim());
    let said = plain
        .get(..label.len())
        .filter(|start| start.eq_ignore_ascii_case(label))
        .and_then(|_| plain.get(label.len()..))
        .filter(|after| !after.starts_with(char::is_alphanumeric));
    let words = said
        .unwrap_or(plain)
        .trim_start_matches([' ', '—', '–', '-', ':', ',', '.', ';'])
        .trim();
    (!words.is_empty()).then(|| clipped(words, MAX_DETAIL_CHARS))
}
