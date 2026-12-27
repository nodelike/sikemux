//! Finding words in a chat, as the Mac's find does: only what text parts say, as the reader
//! sees it, the words taken as written rather than as a pattern.

use serde_json::Value;
use sikemux_markdown::{MdElement, MdNode};
use sikemux_view::chat::{ChatMessage, ChatPart, ChatRole};

#[derive(Clone, Debug)]
pub struct Query {
    pub text: String,
    pub match_case: bool,
    pub whole_word: bool,
}

/// One place a query was found: the part it is in and where in that part's text, counted in
/// UTF-16 units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub part: String,
    pub start: usize,
    pub end: usize,
}

/// One match inside searchable text with both UTF-16 offsets (for the protocol) and UTF-8
/// byte offsets (for fast O(1) preview slicing without re-encoding UTF-16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchSpan {
    pub start_u16: usize,
    pub end_u16: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Precomputed query matcher reused across every message in a full-session search.
pub struct PreparedQuery {
    raw: String,
    whole_word: bool,
    mode: MatchMode,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<Query>() <= 32);
    assert!(std::mem::size_of::<MatchSpan>() <= 32);
    assert!(std::mem::size_of::<Found>() <= 40);
    assert!(std::mem::size_of::<PreparedQuery>() <= 72);
};

enum MatchMode {
    Empty,
    Exact {
        finder: Box<memchr::memmem::Finder<'static>>,
        len: usize,
        needle_u16: usize,
    },
    AsciiFold {
        needle_lower: Vec<u8>,
        anchor_idx: usize,
        anchor_lo: u8,
        anchor_hi: u8,
    },
    UnicodeFold {
        needle: Vec<char>,
    },
}

impl PreparedQuery {
    pub fn new(query: &Query) -> Self {
        let mode = if query.text.is_empty() {
            MatchMode::Empty
        } else if query.match_case {
            MatchMode::Exact {
                finder: Box::new(memchr::memmem::Finder::new(query.text.as_bytes()).into_owned()),
                len: query.text.len(),
                needle_u16: query.text.encode_utf16().count(),
            }
        } else if query.text.is_ascii() {
            let needle_lower: Vec<u8> = query
                .text
                .as_bytes()
                .iter()
                .map(u8::to_ascii_lowercase)
                .collect();
            if let Some((anchor_idx, anchor_lo)) = rarest_ascii_byte(&needle_lower) {
                let anchor_hi = anchor_lo.to_ascii_uppercase();
                MatchMode::AsciiFold {
                    needle_lower,
                    anchor_idx,
                    anchor_lo,
                    anchor_hi,
                }
            } else {
                MatchMode::Empty
            }
        } else {
            MatchMode::UnicodeFold {
                needle: query.text.chars().map(fold_char).collect(),
            }
        };
        Self {
            raw: query.text.clone(),
            whole_word: query.whole_word,
            mode,
        }
    }

    /// Zero-false-negative pre-filter before running the markdown parser on raw text.
    /// Returns `false` only when `searchable_text(role, raw)` cannot possibly contain a match.
    pub fn might_match_markdown(&self, raw: &str) -> bool {
        if self.raw.is_empty() || raw.is_empty() {
            return false;
        }
        if !raw.is_ascii() || !self.raw.is_ascii() {
            return true;
        }
        let bytes = raw.as_bytes();
        // HTML entities (&amp;, &#116;) or newlines between blocks can synthesize query chars.
        if memchr::memchr(b'&', bytes).is_some() || self.raw.as_bytes().contains(&b'\n') {
            return true;
        }
        // GitHub URL references rewrite `https://...` into `owner/repo#12`.
        if self.raw.as_bytes().contains(&b'#') && memchr::memmem::find(bytes, b"://").is_some() {
            return true;
        }
        if self.has_raw_substring(bytes) {
            return true;
        }
        let nlen = self.raw.len();
        if nlen <= 1 {
            return false;
        }
        // Without a contiguous raw match, markdown can still produce a match only if a
        // markdown construct splits the query after some non-empty prefix (e.g. `**ta**sks`).
        match &self.mode {
            MatchMode::Exact { .. } => {
                let needle = self.raw.as_bytes();
                let Some(&first) = needle.first() else {
                    return false;
                };
                let mut at = 0;
                while let Some(rel) = bytes
                    .get(at..)
                    .and_then(|slice| memchr::memchr(first, slice))
                {
                    let pos = at + rel;
                    if split_by_markdown(bytes, pos, needle, true) {
                        return true;
                    }
                    at = pos + 1;
                }
                false
            }
            MatchMode::AsciiFold { needle_lower, .. } => {
                let Some(&first_lo) = needle_lower.first() else {
                    return false;
                };
                let first_hi = first_lo.to_ascii_uppercase();
                let mut at = 0;
                while let Some(slice) = bytes.get(at..) {
                    let rel = if first_lo == first_hi {
                        memchr::memchr(first_lo, slice)
                    } else {
                        memchr::memchr2(first_lo, first_hi, slice)
                    };
                    let Some(rel) = rel else {
                        return false;
                    };
                    let pos = at + rel;
                    if split_by_markdown(bytes, pos, needle_lower, false) {
                        return true;
                    }
                    at = pos + 1;
                }
                false
            }
            MatchMode::Empty => false,
            MatchMode::UnicodeFold { .. } => true,
        }
    }

    fn has_raw_substring(&self, bytes: &[u8]) -> bool {
        match &self.mode {
            MatchMode::Empty => false,
            MatchMode::Exact { finder, .. } => finder.find(bytes).is_some(),
            MatchMode::AsciiFold {
                needle_lower,
                anchor_idx,
                anchor_lo,
                anchor_hi,
            } => {
                let nlen = needle_lower.len();
                if bytes.len() < nlen {
                    return false;
                }
                let mut at = 0;
                while at + nlen <= bytes.len() {
                    let scan_from = at + anchor_idx;
                    let scan_to = bytes.len() - (nlen - 1 - anchor_idx);
                    let Some(window) = bytes.get(scan_from..scan_to) else {
                        return false;
                    };
                    let rel = if anchor_lo == anchor_hi {
                        memchr::memchr(*anchor_lo, window)
                    } else {
                        memchr::memchr2(*anchor_lo, *anchor_hi, window)
                    };
                    let Some(rel) = rel else {
                        return false;
                    };
                    let start = at + rel;
                    if bytes
                        .get(start..start + nlen)
                        .is_some_and(|slice| slice.eq_ignore_ascii_case(needle_lower))
                    {
                        return true;
                    }
                    at = start + 1;
                }
                false
            }
            MatchMode::UnicodeFold { .. } => true,
        }
    }

    pub fn matches(&self, text: &str) -> Vec<(usize, usize)> {
        self.matches_with_bytes(text)
            .into_iter()
            .map(|span| (span.start_u16, span.end_u16))
            .collect()
    }

    pub fn matches_with_bytes(&self, text: &str) -> Vec<MatchSpan> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        match &self.mode {
            MatchMode::Empty => {}
            MatchMode::Exact {
                finder,
                len,
                needle_u16,
            } => {
                let ascii = text.is_ascii();
                let mut at = 0;
                let mut cursor_byte = 0;
                let mut cursor_u16 = 0;
                while at + len <= bytes.len() {
                    let Some(rel) = bytes.get(at..).and_then(|slice| finder.find(slice)) else {
                        break;
                    };
                    let start = at + rel;
                    let end = start + len;
                    if !self.whole_word || is_whole_word_bytes(bytes, start, end) {
                        let (start_u16, end_u16) = if ascii {
                            (start, end)
                        } else {
                            cursor_u16 += text.get(cursor_byte..start).map_or(0, utf16_len);
                            cursor_byte = start;
                            (cursor_u16, cursor_u16 + needle_u16)
                        };
                        out.push(MatchSpan {
                            start_u16,
                            end_u16,
                            start_byte: start,
                            end_byte: end,
                        });
                        at = end;
                    } else {
                        at = start + 1;
                    }
                }
            }
            MatchMode::AsciiFold {
                needle_lower,
                anchor_idx,
                anchor_lo,
                anchor_hi,
            } => {
                if text.is_ascii() {
                    let nlen = needle_lower.len();
                    let mut at = 0;
                    while at + nlen <= bytes.len() {
                        let scan_from = at + anchor_idx;
                        let scan_to = bytes.len() - (nlen - 1 - anchor_idx);
                        let Some(window) = bytes.get(scan_from..scan_to) else {
                            break;
                        };
                        let rel = if anchor_lo == anchor_hi {
                            memchr::memchr(*anchor_lo, window)
                        } else {
                            memchr::memchr2(*anchor_lo, *anchor_hi, window)
                        };
                        let Some(rel) = rel else {
                            break;
                        };
                        let start = at + rel;
                        let end = start + nlen;
                        if bytes
                            .get(start..end)
                            .is_some_and(|slice| slice.eq_ignore_ascii_case(needle_lower))
                            && (!self.whole_word || is_whole_word_bytes(bytes, start, end))
                        {
                            out.push(MatchSpan {
                                start_u16: start,
                                end_u16: end,
                                start_byte: start,
                                end_byte: end,
                            });
                            at = end;
                        } else {
                            at = start + 1;
                        }
                    }
                } else {
                    let needle: Vec<char> = needle_lower.iter().map(|&b| b as char).collect();
                    matches_unicode(text, &needle, self.whole_word, &mut out);
                }
            }
            MatchMode::UnicodeFold { needle } => {
                matches_unicode(text, needle, self.whole_word, &mut out);
            }
        }
        out
    }
}

fn split_by_markdown(bytes: &[u8], pos: usize, needle: &[u8], match_case: bool) -> bool {
    let Some(hay_rest) = bytes.get(pos + 1..) else {
        return false;
    };
    let Some(needle_rest) = needle.get(1..) else {
        return false;
    };
    for (&b, &n) in hay_rest.iter().zip(needle_rest.iter()) {
        let same = if match_case {
            b == n
        } else {
            b.to_ascii_lowercase() == n
        };
        if !same {
            return is_markdown_delimiter(b);
        }
    }
    // Reached end of `bytes` while matching a prefix: cannot contain the rest unless split.
    false
}

fn is_markdown_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'*' | b'_'
            | b'~'
            | b'`'
            | b'\\'
            | b'['
            | b']'
            | b'<'
            | b'>'
            | b'$'
            | b'\n'
            | b'\r'
            | b'|'
            | b'!'
            | b' '
            | b'\t'
            | b'-'
            | b'='
    )
}

fn fold_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

fn rarest_ascii_byte(lower: &[u8]) -> Option<(usize, u8)> {
    lower
        .iter()
        .copied()
        .enumerate()
        .min_by_key(|&(_, b)| ascii_freq(b))
}

fn ascii_freq(b: u8) -> u8 {
    match b {
        b' ' => 255,
        b'e' => 240,
        b't' => 230,
        b'a' => 220,
        b'o' => 210,
        b'i' => 200,
        b'n' => 195,
        b's' => 190,
        b'r' => 185,
        b'h' => 170,
        b'l' => 160,
        b'd' => 150,
        b'c' => 140,
        b'u' => 135,
        b'm' => 130,
        b'f' | b'p' | b'g' | b'w' | b'y' | b'b' => 110,
        b'v' | b'k' => 70,
        b'x' | b'j' | b'q' | b'z' => 30,
        _ => 90,
    }
}

fn is_word_byte(b: Option<u8>) -> bool {
    b.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_whole_word_bytes(bytes: &[u8], start: usize, end: usize) -> bool {
    let before = start.checked_sub(1).and_then(|i| bytes.get(i)).copied();
    let first = bytes.get(start).copied();
    let last = end.checked_sub(1).and_then(|i| bytes.get(i)).copied();
    let after = bytes.get(end).copied();
    is_word_byte(before) != is_word_byte(first) && is_word_byte(last) != is_word_byte(after)
}

fn matches_unicode(text: &str, needle: &[char], whole_word: bool, out: &mut Vec<MatchSpan>) {
    if needle.is_empty() {
        return;
    }
    let mut hay = Vec::new();
    let mut folded = Vec::new();
    let mut bytes = Vec::new();
    let mut units = Vec::new();
    let mut unit = 0usize;
    for (byte_at, c) in text.char_indices() {
        hay.push(c);
        folded.push(fold_char(c));
        bytes.push(byte_at);
        units.push(unit);
        unit += c.len_utf16();
    }
    bytes.push(text.len());
    units.push(unit);
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
    let mut at = 0;
    while at + needle.len() <= folded.len() {
        if folded.get(at..at + needle.len()) == Some(needle) {
            let end = at + needle.len();
            let before = at.checked_sub(1).and_then(|before| hay.get(before));
            let whole = !whole_word
                || (word(before) != word(hay.get(at))
                    && word(hay.get(end - 1)) != word(hay.get(end)));
            if whole {
                if let (Some(&start_u16), Some(&end_u16), Some(&start_byte), Some(&end_byte)) =
                    (units.get(at), units.get(end), bytes.get(at), bytes.get(end))
                {
                    out.push(MatchSpan {
                        start_u16,
                        end_u16,
                        start_byte,
                        end_byte,
                    });
                }
                at = end;
                continue;
            }
        }
        at += 1;
    }
}

/// The visible searchable text of raw markdown `text` written by `role`, matching
/// [`searchable`] without building a `serde_json::Value` AST.
pub fn searchable_text(role: ChatRole, text: &str) -> String {
    let mut options = crate::send::reading(role);
    // File-path tagging and HTML image extraction never alter visible text; URL reference
    // rewriting only fires when a URL scheme is present.
    options.file_paths = false;
    options.html_images = false;
    if !text.contains("://") {
        options.references = false;
    }
    let blocks = sikemux_markdown::parse(text, options, 0);
    let mut shown = String::with_capacity(text.len());
    for block in &blocks {
        if !shown.is_empty() {
            shown.push('\n');
        }
        visible_element(block, &mut shown);
    }
    shown
}

fn visible_node(node: &MdNode, out: &mut String) {
    match node {
        MdNode::Text(text) => out.push_str(text),
        MdNode::Element(element) => visible_element(element, out),
    }
}

fn visible_element(element: &MdElement, out: &mut String) {
    match element {
        MdElement::Code { v, .. } | MdElement::Pre { v, .. } => out.push_str(v),
        MdElement::Br => out.push('\n'),
        MdElement::Img { .. } | MdElement::Hr | MdElement::Fnref { .. } => {}
        MdElement::Ul { c }
        | MdElement::Ol { c, .. }
        | MdElement::Quote { c }
        | MdElement::Details { c, .. } => {
            for (at, child) in c.iter().enumerate() {
                if at > 0 {
                    out.push('\n');
                }
                visible_node(child, out);
            }
        }
        MdElement::P { c }
        | MdElement::H { c, .. }
        | MdElement::Li { c, .. }
        | MdElement::Fndef { c, .. }
        | MdElement::Em { c }
        | MdElement::Strong { c }
        | MdElement::Del { c }
        | MdElement::Faint { c }
        | MdElement::A { c, .. }
        | MdElement::Path { c, .. }
        | MdElement::Div { c, .. } => {
            for child in c {
                visible_node(child, out);
            }
        }
        MdElement::Table { head, rows, .. } => {
            for cell in head.iter().flatten().chain(rows.iter().flatten()) {
                for child in cell {
                    visible_node(child, out);
                }
            }
        }
    }
}

/// The text of `part` a find looks through: a text part's words as they are drawn, without
/// their markup, each block on a line of its own. Other parts are never searched.
pub fn searchable(part: &ChatPart) -> Option<String> {
    let ChatPart::Text { text, md, .. } = part else {
        return None;
    };
    let Some(tree) = md else {
        return Some(text.clone());
    };
    let mut shown = String::new();
    if let Value::Array(blocks) = &tree.blocks {
        for block in blocks {
            if !shown.is_empty() {
                shown.push('\n');
            }
            visible(block, &mut shown);
        }
    }
    Some(shown)
}

fn visible(node: &Value, out: &mut String) {
    match node {
        Value::String(text) => out.push_str(text),
        Value::Object(element) => {
            match element.get("t").and_then(Value::as_str) {
                Some("code" | "pre") => {
                    out.push_str(element.get("v").and_then(Value::as_str).unwrap_or_default());
                    return;
                }
                Some("br") => {
                    out.push('\n');
                    return;
                }
                Some("img" | "hr" | "fnref") => return,
                _ => {}
            }
            let blocks = matches!(
                element.get("t").and_then(Value::as_str),
                Some("ul" | "ol" | "quote" | "details")
            );
            for (at, child) in children(element).enumerate() {
                if blocks && at > 0 {
                    out.push('\n');
                }
                visible(child, out);
            }
        }
        _ => {}
    }
}

fn children(element: &serde_json::Map<String, Value>) -> Box<dyn Iterator<Item = &Value> + '_> {
    if let Some(Value::Array(c)) = element.get("c") {
        return Box::new(c.iter());
    }
    if element.get("t").and_then(Value::as_str) == Some("table") {
        let head = element
            .get("head")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        let rows = element
            .get("rows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|row| row.as_array().into_iter().flatten());
        return Box::new(
            head.chain(rows)
                .flat_map(|cell| cell.as_array().into_iter().flatten()),
        );
    }
    Box::new(std::iter::empty())
}

/// Every place `query` is found in `row`'s text parts, in reading order.
pub fn found_in(row: &ChatMessage, query: &Query) -> Vec<Found> {
    let prepared = PreparedQuery::new(query);
    row.parts
        .iter()
        .filter_map(|part| Some((part_id(part)?, searchable(part)?)))
        .flat_map(|(part, text)| {
            prepared
                .matches(&text)
                .into_iter()
                .map(move |(start, end)| Found {
                    part: part.clone(),
                    start,
                    end,
                })
        })
        .collect()
}

fn part_id(part: &ChatPart) -> Option<String> {
    match part {
        ChatPart::Text { id, .. } => Some(id.clone()),
        _ => None,
    }
}

/// Where `query` is in `text`, as UTF-16 ranges. The query is taken literally; ignoring case
/// folds each character simply, and a whole word has no ASCII letter, digit or `_` either
/// side, as JavaScript's `\b` sees it.
pub fn matches(text: &str, query: &Query) -> Vec<(usize, usize)> {
    PreparedQuery::new(query).matches(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::send::with_trees;
    use sikemux_view::chat::{ChatMessage, ChatPart, ChatRole};

    #[test]
    fn searchable_text_matches_value_tree_searchable_identically() {
        let samples = [
            "Simple paragraph with **bold** and *italic* and `inline code`.",
            "# Heading\n\n- item one\n- item two\n\n> quote line 1\n> quote line 2\n\n```rust\nlet x = 1;\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |",
            "Split **ta**sks and [link](https://example.com) and entity &amp; ref https://github.com/o/r/issues/12",
            "User typed <b>html</b> literally and **tasks**",
        ];
        for role in [ChatRole::Assistant, ChatRole::User] {
            for sample in samples {
                let mut msg: ChatMessage = serde_json::from_value(serde_json::json!({
                    "id": "m1",
                    "role": role,
                    "parts": [],
                }))
                .unwrap();
                msg.parts.push(ChatPart::Text {
                    id: "p0".into(),
                    text: sample.to_owned(),
                    md: None,
                    cut_bytes: None,
                });
                let row = with_trees(msg);
                let expected = searchable(&row.parts[0]).unwrap();
                let actual = searchable_text(role, sample);
                assert_eq!(
                    actual, expected,
                    "mismatch for role={role:?} sample={sample:?}"
                );
            }
        }
    }

    #[test]
    fn prepared_query_matches_case_whole_word_unicode_and_split_markdown() {
        let q_ci = PreparedQuery::new(&Query {
            text: "tasks".into(),
            match_case: false,
            whole_word: true,
        });
        assert_eq!(
            q_ci.matches("Tasks subtasks tasks TASKS"),
            vec![(0, 5), (15, 20), (21, 26)]
        );
        assert!(q_ci.might_match_markdown("Check **ta**sks now"));
        assert!(q_ci.might_match_markdown("Check `t`asks now"));
        assert!(q_ci.might_match_markdown("Check &#116;asks now"));
        assert!(!q_ci.might_match_markdown("No matching words here: taking status that"));

        let q_cs = PreparedQuery::new(&Query {
            text: "Tasks".into(),
            match_case: true,
            whole_word: true,
        });
        assert_eq!(q_cs.matches("Tasks tasks TASKS"), vec![(0, 5)]);

        let q_sub = PreparedQuery::new(&Query {
            text: "tasks".into(),
            match_case: false,
            whole_word: false,
        });
        assert_eq!(q_sub.matches("subtasks"), vec![(3, 8)]);

        // Surrogate pair (😀 = 2 UTF-16 units) before match.
        assert_eq!(q_ci.matches("😀 tasks"), vec![(3, 8)]);
        assert_eq!(q_cs.matches("😀 Tasks"), vec![(3, 8)]);

        let q_uni = PreparedQuery::new(&Query {
            text: "café".into(),
            match_case: false,
            whole_word: false,
        });
        assert_eq!(q_uni.matches("CAFÉ café"), vec![(0, 4), (5, 9)]);
    }
}
