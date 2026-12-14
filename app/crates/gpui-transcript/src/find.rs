//! Finding text in a transcript, or in one markdown drawn on its own: every place a query is
//! found, in reading order.

use std::ops::Range;

use gpui::Pixels;

use crate::select::{DocSelect, Mark, RowHit};
use crate::{Markdown, Style};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub text: String,
    pub match_case: bool,
    pub whole_word: bool,
}

/// A place the query was found: the text it is in, by row, doc, block and text, and
/// its bytes there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hit {
    pub at: (usize, usize, usize, u32),
    pub range: Range<usize>,
}

/// Precomputed needle matcher so searching across many blocks avoids repeated allocations.
pub(crate) struct PreparedQuery {
    whole_word: bool,
    mode: MatchMode,
}

enum MatchMode {
    Empty,
    Exact {
        finder: Box<memchr::memmem::Finder<'static>>,
        len: usize,
    },
    AsciiFold {
        needle_lower: Vec<u8>,
        anchor_idx: usize,
        anchor_lo: u8,
        anchor_hi: u8,
    },
    UnicodeFold {
        needle_lower: String,
    },
}

impl PreparedQuery {
    pub(crate) fn new(query: &Query) -> Self {
        let mode = if query.text.is_empty() {
            MatchMode::Empty
        } else if query.match_case {
            MatchMode::Exact {
                finder: Box::new(memchr::memmem::Finder::new(query.text.as_bytes()).into_owned()),
                len: query.text.len(),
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
                needle_lower: query.text.chars().flat_map(char::to_lowercase).collect(),
            }
        };
        Self {
            whole_word: query.whole_word,
            mode,
        }
    }

    pub(crate) fn ranges_in(&self, text: &str) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        match &self.mode {
            MatchMode::Empty => return out,
            MatchMode::Exact { finder, len } => {
                let mut at = 0;
                while at + len <= bytes.len() {
                    let Some(rel) = bytes.get(at..).and_then(|slice| finder.find(slice)) else {
                        break;
                    };
                    let start = at + rel;
                    let end = start + len;
                    if !self.whole_word || is_whole_word_bytes(bytes, start, end) {
                        out.push(start..end);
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
                            out.push(start..end);
                            at = end;
                        } else {
                            at = start + 1;
                        }
                    }
                } else {
                    let needle = std::str::from_utf8(needle_lower).unwrap_or_default();
                    for range in folded_found_in(text, needle) {
                        if !self.whole_word || is_whole_word_bytes(bytes, range.start, range.end) {
                            out.push(range);
                        }
                    }
                }
            }
            MatchMode::UnicodeFold { needle_lower } => {
                for range in folded_found_in(text, needle_lower) {
                    if !self.whole_word || is_whole_word_bytes(bytes, range.start, range.end) {
                        out.push(range);
                    }
                }
            }
        }
        out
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

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_whole_word_bytes(bytes: &[u8], start: usize, end: usize) -> bool {
    let before = start.checked_sub(1).and_then(|i| bytes.get(i)).copied();
    let after = bytes.get(end).copied();
    !before.is_some_and(is_word_byte) && !after.is_some_and(is_word_byte)
}

#[cfg(test)]
pub(crate) fn ranges_in(text: &str, query: &Query) -> Vec<Range<usize>> {
    PreparedQuery::new(query).ranges_in(text)
}

fn found_in(hay: &str, needle: &str) -> Vec<Range<usize>> {
    hay.match_indices(needle)
        .map(|(at, found)| at..at + found.len())
        .collect()
}

/// Finds `needle` in `text` with both lowered a character at a time, as `É` lowers to `é`
/// but `İ` to two characters, and answers each place as the whole characters of `text` it covers.
fn folded_found_in(text: &str, needle_lower: &str) -> Vec<Range<usize>> {
    let mut hay = String::with_capacity(text.len());
    let mut from: Vec<Range<usize>> = Vec::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        let source = at..at + c.len_utf8();
        hay.extend(c.to_lowercase());
        from.resize(hay.len(), source);
    }
    found_in(&hay, needle_lower)
        .into_iter()
        .filter_map(|found| {
            let first = from.get(found.start)?;
            let last = from.get(found.end.checked_sub(1)?)?;
            let starts = found
                .start
                .checked_sub(1)
                .and_then(|before| from.get(before))
                .is_none_or(|before| before != first);
            let ends = from.get(found.end).is_none_or(|next| next != last);
            (starts && ends).then_some(first.start..last.end)
        })
        .collect()
}

/// The transcript came to find something else, or the reader moved to another place found.
pub struct FoundChanged;

/// Find in one markdown drawn on its own, as a file's preview is: the places found and the one
/// the reader is on.
#[derive(Clone)]
pub struct DocFind {
    hits: Vec<Hit>,
    current: usize,
}

impl DocFind {
    pub fn new(doc: &Markdown, query: &Query) -> DocFind {
        let prepared = PreparedQuery::new(query);
        let mut hits = Vec::new();
        for block in 0..doc.blocks().len() {
            for (n, text) in (1..).zip(doc.texts(block)) {
                hits.extend(prepared.ranges_in(&text).into_iter().map(|range| Hit {
                    at: (0, 0, block, n),
                    range,
                }));
            }
        }
        DocFind { hits, current: 0 }
    }

    /// Which place found the reader is on, counting from 0, and how many there are.
    pub fn found(&self) -> (usize, usize) {
        (self.current, self.hits.len())
    }

    /// Moves to the next place found, or the one before, round the ends.
    pub fn step(&mut self, forward: bool) {
        let total = self.hits.len();
        if total == 0 {
            return;
        }
        self.current = match forward {
            true => (self.current + 1) % total,
            false => (self.current + total - 1) % total,
        };
    }

    /// Every place found, with the reader's own apart, as a pen marks them.
    pub(crate) fn row_hits(&self) -> Vec<RowHit> {
        (self.hits.iter().enumerate())
            .map(|(ix, hit)| RowHit {
                text: (hit.at.1, hit.at.2, hit.at.3),
                range: hit.range.clone(),
                mark: match ix == self.current {
                    true => Mark::Current,
                    false => Mark::Found,
                },
            })
            .collect()
    }

    /// How far below the top of `doc` the place the reader is on is, as the last frame laid it
    /// out: its line once that frame drew its text, else the top of its block.
    pub fn current_offset(
        &self,
        doc: &Markdown,
        style: &Style,
        drawn: &DocSelect,
    ) -> Option<Pixels> {
        let hit = self.hits.get(self.current)?;
        let (_, _, block, n) = hit.at;
        let line = drawn.shown.borrow().iter().find_map(|text| {
            let held = (text.key.1, text.key.2, text.key.3) == (0, block, n)
                && (text.offset..=text.offset + text.len).contains(&hit.range.start);
            held.then(|| {
                text.layout
                    .position_for_index(hit.range.start - text.offset)
            })?
        });
        if let (Some(line), Some(top)) = (line, doc.top.get()) {
            return Some(line.y - top);
        }
        doc.blocks()
            .get(..block)?
            .iter()
            .try_fold(Pixels::ZERO, |sum, node| {
                Some(sum + node.size.get()?.height + style.gap)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_respect_case_whole_word_and_unicode() {
        let text = "Tasks subtasks tasks TASKS café CAFÉ";
        assert_eq!(
            ranges_in(
                text,
                &Query {
                    text: "tasks".into(),
                    match_case: false,
                    whole_word: false,
                }
            ),
            vec![0..5, 9..14, 15..20, 21..26]
        );
        assert_eq!(
            ranges_in(
                text,
                &Query {
                    text: "tasks".into(),
                    match_case: false,
                    whole_word: true,
                }
            ),
            vec![0..5, 15..20, 21..26]
        );
        assert_eq!(
            ranges_in(
                text,
                &Query {
                    text: "Tasks".into(),
                    match_case: true,
                    whole_word: true,
                }
            ),
            vec![0..5]
        );
        assert_eq!(
            ranges_in(
                text,
                &Query {
                    text: "café".into(),
                    match_case: false,
                    whole_word: false,
                }
            ),
            vec![27..32, 33..38]
        );
    }
}
