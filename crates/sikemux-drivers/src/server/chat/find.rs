//! Finding words anywhere in a chat, in the rows held in memory and back through its history
//! on disk, a bounded step at a time: each call answers what it found and where to go on from.

use std::time::{Duration, Instant};

pub use sikemux_calls::chat_find::{
    FindAnswer, FindAt, FindCounted, FindDirection, FindHit, FindParams, FindScanned,
};
use sikemux_fold::{searchable, searchable_text, PageOf, PreparedQuery, Query};
use sikemux_view::chat::{ChatMessage, ChatPart};

/// The most hits one call answers, and how many unless asked for fewer.
const MOST_HITS: usize = 1000;
const HITS: usize = 50;
/// What one call reads at most, of rows and of time, before it answers and says where to go on.
const STEP_BYTES: usize = 64 * 1024 * 1024;
const STEP_TIME: Duration = Duration::from_millis(1500);
/// A batch of rows read at a time.
const BATCH_BYTES: usize = 2 * 1024 * 1024;
/// The words shown either side of a hit.
const PREVIEW_CHARS: usize = 30;

/// What a find reads its rows from: the next batch past an event, as clients are sent them.
pub trait Rows {
    /// The rows `wanted` asks for nearest the event first, about `budget` bytes of them, and
    /// whether none are left beyond them.
    fn batch(&self, wanted: PageOf, budget: usize) -> Result<(Vec<ChatMessage>, bool), String>;
    /// Whether a newer find from the same client took this one's place.
    fn superseded(&self) -> bool;
}

pub fn step(rows: &impl Rows, params: &FindParams) -> Result<FindAnswer, String> {
    let query = Query {
        text: params.query.clone(),
        match_case: params.match_case,
        whole_word: params.whole_word,
    };
    let prepared = PreparedQuery::new(&query);
    let older = params.direction == FindDirection::Older;
    let limit = params.limit.unwrap_or(HITS).clamp(1, MOST_HITS);
    let started = Instant::now();
    let mut at = params.from.clone();
    let mut counted = at.as_ref().map_or(0, |at| at.counted);
    let mut hits = Vec::new();
    let mut scanned = FindScanned::default();
    let mut read = 0usize;
    let mut complete = false;
    let mut seen_rows = 0usize;
    'reading: while read < STEP_BYTES && started.elapsed() < STEP_TIME && !rows.superseded() {
        let wanted = match (&at, older) {
            (None, true) => PageOf::Before(u64::MAX),
            (None, false) => PageOf::From(0),
            (Some(at), true) if at.part.is_empty() => PageOf::Before(at.event),
            (Some(at), false) if at.part.is_empty() => PageOf::After(at.event),
            (Some(at), true) => PageOf::Before(at.event.saturating_add(1)),
            (Some(at), false) => PageOf::From(at.event),
        };
        let (batch, last) = rows.batch(wanted, BATCH_BYTES)?;
        if batch.is_empty() {
            complete = true;
            break;
        }
        for row in batch {
            seen_rows += 1;
            if seen_rows.is_multiple_of(64) && rows.superseded() {
                break 'reading;
            }
            let Some(event) = row.from_event else {
                continue;
            };
            read += row_size_estimate(&row);
            scanned.from_event = Some(scanned.from_event.map_or(event, |seen| seen.min(event)));
            scanned.to_event = Some(scanned.to_event.map_or(event, |seen| seen.max(event)));

            let part_count = row.parts.len();
            for step_ix in 0..part_count {
                let part_ix = if older {
                    part_count - 1 - step_ix
                } else {
                    step_ix
                };
                let Some(part) = row.parts.get(part_ix) else {
                    continue;
                };
                let ChatPart::Text { id, text, md, .. } = part else {
                    continue;
                };
                if md.is_none() && !prepared.might_match_markdown(text) {
                    continue;
                }
                let shown = match md {
                    Some(_) => match searchable(part) {
                        Some(shown) => shown,
                        None => continue,
                    },
                    None => searchable_text(row.role, text),
                };
                let mut spans = prepared.matches_with_bytes(&shown);
                if spans.is_empty() {
                    continue;
                }
                if older {
                    spans.reverse();
                }
                for span in spans {
                    let here = FindAt {
                        event,
                        part: id.clone(),
                        offset: span.start_u16,
                        counted,
                    };
                    if at
                        .as_ref()
                        .is_some_and(|at| !beyond(&row, &here, at, older))
                    {
                        continue;
                    }
                    counted += 1;
                    if !params.count_only {
                        hits.push(FindHit {
                            row: row.id.clone(),
                            from_event: event,
                            part: id.clone(),
                            range: [span.start_u16, span.end_u16],
                            preview: preview_bytes(&shown, span.start_byte, span.end_byte),
                        });
                    }
                    at = Some(FindAt { counted, ..here });
                    if hits.len() >= limit {
                        break 'reading;
                    }
                }
            }
            at = Some(FindAt {
                event,
                part: String::new(),
                offset: 0,
                counted,
            });
        }
        if last {
            complete = true;
            break;
        }
    }
    let next = (!complete).then_some(at).flatten();
    Ok(FindAnswer {
        hits,
        next,
        scanned,
        counted: FindCounted {
            matches: counted,
            complete,
        },
    })
}

fn row_size_estimate(row: &ChatMessage) -> usize {
    row.parts
        .iter()
        .map(|part| match part {
            ChatPart::Text { text, .. } | ChatPart::Thought { text, .. } => text.len() + 64,
            _ => 128,
        })
        .sum::<usize>()
        + 128
}

/// Whether `here` lies past `at` in the direction the find reads, so it was not yet answered.
fn beyond(row: &ChatMessage, here: &FindAt, at: &FindAt, older: bool) -> bool {
    if here.event != at.event {
        return (here.event < at.event) == older;
    }
    if at.part.is_empty() {
        return false;
    }
    let place = |part: &str| {
        row.parts
            .iter()
            .position(|each| matches!(each, ChatPart::Text { id, .. } if id == part))
    };
    let (mine, theirs) = (place(&here.part), place(&at.part));
    match mine.cmp(&theirs) {
        std::cmp::Ordering::Equal => (here.offset < at.offset) == older && here.offset != at.offset,
        order => (order == std::cmp::Ordering::Less) == older,
    }
}

fn preview_bytes(text: &str, start: usize, end: usize) -> String {
    let before = text.get(..start).unwrap_or_default();
    let hit = text.get(start..end).unwrap_or_default();
    let after = text.get(end..).unwrap_or_default();

    let mut lead_chars = before.char_indices().rev();
    let mut lead_start = before.len();
    for _ in 0..PREVIEW_CHARS {
        let Some((idx, _)) = lead_chars.next() else {
            break;
        };
        lead_start = idx;
    }
    let cut_before = lead_chars.next().is_some();
    let lead = before.get(lead_start..).unwrap_or_default();

    let mut tail_chars = after.char_indices();
    let mut tail_end = 0;
    for _ in 0..PREVIEW_CHARS {
        let Some((idx, ch)) = tail_chars.next() else {
            break;
        };
        tail_end = idx + ch.len_utf8();
    }
    let cut_after = tail_chars.next().is_some();
    let tail = after.get(..tail_end).unwrap_or_default();

    let mut out = String::with_capacity(
        lead.len()
            + hit.len()
            + tail.len()
            + usize::from(cut_before) * 3
            + usize::from(cut_after) * 3,
    );
    if cut_before {
        out.push('…');
    }
    for piece in [lead, hit, tail] {
        for ch in piece.chars() {
            out.push(if ch == '\n' { ' ' } else { ch });
        }
    }
    if cut_after {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::chat::ChatRole;

    struct StaticRows(Vec<ChatMessage>);

    impl Rows for StaticRows {
        fn batch(
            &self,
            wanted: PageOf,
            _budget: usize,
        ) -> Result<(Vec<ChatMessage>, bool), String> {
            let mut rows: Vec<ChatMessage> = self
                .0
                .iter()
                .filter(|row| match (wanted, row.from_event) {
                    (PageOf::Before(before), Some(ev)) => ev < before,
                    (PageOf::After(after), Some(ev)) => ev > after,
                    (PageOf::From(from), Some(ev)) => ev >= from,
                    _ => false,
                })
                .cloned()
                .collect();
            if matches!(wanted, PageOf::Before(_)) {
                rows.reverse();
            }
            Ok((rows, true))
        }

        fn superseded(&self) -> bool {
            false
        }
    }

    fn msg(event: u64, id: &str, role: ChatRole, text: &str) -> ChatMessage {
        let mut row: ChatMessage = serde_json::from_value(serde_json::json!({
            "id": id,
            "role": role,
            "fromEvent": event,
            "parts": [],
        }))
        .unwrap();
        row.parts.push(ChatPart::Text {
            id: "p0".into(),
            text: text.to_owned(),
            md: None,
            cut_bytes: None,
        });
        row
    }

    fn params(query: &str, match_case: bool, whole_word: bool) -> FindParams {
        FindParams {
            agent_id: "a".into(),
            feed: "f".into(),
            query: query.into(),
            match_case,
            whole_word,
            from: None,
            direction: FindDirection::Older,
            limit: Some(100),
            count_only: false,
        }
    }

    #[test]
    fn step_handles_case_whole_word_markdown_and_preview_accurately() {
        let rows = StaticRows(vec![
            msg(10, "r1", ChatRole::User, "check subtasks and tasks"),
            msg(
                20,
                "r2",
                ChatRole::Assistant,
                "Finished **Ta**sks and `Tasks`",
            ),
            msg(
                30,
                "r3",
                ChatRole::Assistant,
                "No matches in this line at all",
            ),
            msg(
                40,
                "r4",
                ChatRole::Assistant,
                &format!("{} Tasks {}", "a".repeat(40), "b".repeat(40)),
            ),
        ]);

        // Case-insensitive + whole-word: r4("Tasks"), r2("Tasks"), r2("Tasks"), r1("tasks") -> 4 hits, newest first.
        let ci_word = step(&rows, &params("tasks", false, true)).unwrap();
        assert!(ci_word.counted.complete);
        assert_eq!(ci_word.counted.matches, 4);
        let hit_rows: Vec<&str> = ci_word.hits.iter().map(|h| h.row.as_str()).collect();
        assert_eq!(hit_rows, vec!["r4", "r2", "r2", "r1"]);
        assert!(ci_word.hits[0].preview.starts_with('…'));
        assert!(ci_word.hits[0].preview.ends_with('…'));
        assert!(ci_word.hits[0].preview.contains("Tasks"));

        // Case-sensitive + whole-word: matches only "Tasks" (r4 and r2 twice: "**Ta**sks" -> "Tasks", "`Tasks`" -> "Tasks").
        let cs_word = step(&rows, &params("Tasks", true, true)).unwrap();
        assert_eq!(cs_word.counted.matches, 3);
        let cs_rows: Vec<&str> = cs_word.hits.iter().map(|h| h.row.as_str()).collect();
        assert_eq!(cs_rows, vec!["r4", "r2", "r2"]);

        // Case-insensitive + substring (whole_word = false): also catches "subtasks" in r1 -> 5 hits.
        let ci_sub = step(&rows, &params("tasks", false, false)).unwrap();
        assert_eq!(ci_sub.counted.matches, 5);
    }
}
