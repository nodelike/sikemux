//! The pages of a chat a client scrolls back through, chosen under the chat's lock and read
//! from disk once it is let go.

use serde_json::Value;
use sikemux_fold::{ChatEvent, ChatEventKind, PageOf};

use super::super::super::history::{History, Page, Reader};
use super::super::{MAX_REPLAY_BYTES, PAGE_BYTES};
use super::Replay;

/// Which rows of a chat a client asks for, by event index.
#[derive(Clone, Copy, Debug)]
pub enum Anchor {
    Before(u64),
    After(u64),
    /// The row holding the event, and about half a page either side of it.
    Around(u64),
}

/// The events a page folds, chosen under the chat's lock. The part on disk is read once the
/// lock is let go; the newest, not yet on disk, are copied with the choice.
pub(in super::super) struct Planned {
    pub(in super::super) reader: Option<Reader>,
    pub(in super::super) lo: u64,
    pub(in super::super) hi: u64,
    pub(in super::super) held: Vec<(u64, ChatEvent)>,
    /// The chat holds more on the side the page reads away from.
    pub(in super::super) beyond: bool,
    /// The person's ask the turn the events start inside of answers, when its prompt is held.
    ask: Option<u64>,
    /// The prompt that opened that turn, on disk, when it is not held.
    prompt: Option<u64>,
}

impl Planned {
    /// Where a client goes on from past these events, when the chat goes on past them.
    pub(in super::super) fn edge(&self, side: PageOf) -> Option<u64> {
        let edge = match side {
            PageOf::Before(_) => self.lo,
            PageOf::After(_) | PageOf::From(_) => self.hi.saturating_sub(1),
        };
        self.beyond.then_some(edge)
    }

    /// The person's ask the turn these events start inside of answers, read from disk when its
    /// prompt is not held.
    pub(in super::super) fn ask(&self) -> Option<u64> {
        if self.ask.is_some() {
            return self.ask;
        }
        let prompt = self.prompt?;
        let read = self.reader.as_ref()?.range(prompt, prompt + 1).ok()?;
        ask_of(&read.first()?.1)
    }
}

/// Cached history reader and turn index for a single `chatFind` pass, avoiding repeated file
/// opens, point clones, and O(N^2) re-decompression on compressed history.
pub(in super::super) struct FindSource {
    reader: Option<Reader>,
    first: u64,
    on_disk: u64,
    next: u64,
    end_bytes: u64,
    points: Vec<(u64, u64, bool)>,
    tail: Vec<(u64, ChatEvent)>,
}

/// One chunk of history events read for full-session find.
pub(in super::super) struct FindBatch {
    pub(in super::super) events: Vec<(u64, ChatEvent)>,
    pub(in super::super) ask: Option<u64>,
    pub(in super::super) beyond: bool,
    pub(in super::super) boundary: u64,
}

impl FindSource {
    pub(in super::super) fn preload(&self) -> Result<(), String> {
        if let Some(reader) = &self.reader {
            reader.preload().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(in super::super) fn still_current(&self) -> bool {
        self.reader.as_ref().is_none_or(Reader::still_current)
    }

    /// Reads the next chunk of events for `side` up to `budget` raw bytes.
    pub(in super::super) fn read_batch(
        &self,
        side: PageOf,
        budget: u64,
    ) -> Result<FindBatch, String> {
        let (lo, hi, beyond) = self.plan_bounds(side, budget);
        if lo >= hi {
            return Ok(FindBatch {
                events: Vec::new(),
                ask: None,
                beyond: false,
                boundary: lo,
            });
        }
        let mut events = match &self.reader {
            Some(reader) if lo < self.on_disk => reader
                .range(lo, hi.min(self.on_disk))
                .map_err(|error| error.to_string())?,
            _ => Vec::new(),
        };
        if hi > self.on_disk && !self.tail.is_empty() {
            let start = self.tail.partition_point(|(index, _)| *index < lo);
            for (index, event) in self.tail.get(start..).unwrap_or_default() {
                if *index >= hi {
                    break;
                }
                events.push((*index, event.clone()));
            }
        }
        let ask = self.opening_ask(lo);
        let boundary = match side {
            PageOf::Before(_) => lo,
            PageOf::After(_) | PageOf::From(_) => hi.saturating_sub(1),
        };
        Ok(FindBatch {
            events,
            ask,
            beyond,
            boundary,
        })
    }

    fn plan_bounds(&self, side: PageOf, budget: u64) -> (u64, u64, bool) {
        match side {
            PageOf::Before(before) => {
                let before = before.min(self.next);
                if before <= self.first {
                    return (self.first, self.first, false);
                }
                let pos = self.points.partition_point(|&(index, _, _)| index < before);
                let point = self.points.get(pos).map(|&(index, at, _)| (index, at));
                let turn = self
                    .points
                    .get(pos..)
                    .unwrap_or_default()
                    .iter()
                    .find(|&&(_, _, starts)| starts)
                    .map(|&(index, at, _)| (index, at));
                let (hi, to) = match (turn, point) {
                    (Some(t), Some(p)) if t.1.saturating_sub(p.1) <= budget => t,
                    (_, Some(p)) => p,
                    _ => (self.next, self.end_bytes),
                };
                let before_points = self.points.get(..pos).unwrap_or_default();
                let (mut turn_lo, mut piece_lo) = (None, None);
                for &(index, at, starts) in before_points.iter().rev() {
                    if to.saturating_sub(at) > budget {
                        break;
                    }
                    piece_lo = Some(index);
                    if starts {
                        turn_lo = Some(index);
                    }
                }
                let lo = turn_lo
                    .or(piece_lo)
                    .or_else(|| before_points.last().map(|&(index, _, _)| index))
                    .unwrap_or(self.first);
                (lo, hi, lo > self.first)
            }
            PageOf::After(after) => self.plan_forward(after.saturating_add(1), budget),
            PageOf::From(from) => self.plan_forward(from, budget),
        }
    }

    fn plan_forward(&self, from: u64, budget: u64) -> (u64, u64, bool) {
        if from >= self.next {
            return (self.next, self.next, false);
        }
        let pos = self.points.partition_point(|&(index, _, _)| index <= from);
        let before_points = self.points.get(..pos).unwrap_or_default();
        let start = before_points
            .iter()
            .rev()
            .find(|&&(_, _, starts)| starts)
            .or_else(|| before_points.last())
            .map_or((self.first, 0), |&(index, at, _)| (index, at));
        let mut hi = self.next;
        for &(index, at, _) in self.points.get(pos..).unwrap_or_default() {
            if at.saturating_sub(start.1) > budget {
                hi = index;
                break;
            }
        }
        (start.0, hi, hi < self.next)
    }

    fn opening_ask(&self, lo: u64) -> Option<u64> {
        let pos = self.points.partition_point(|&(index, _, _)| index <= lo);
        let opened = self
            .points
            .get(..pos)
            .unwrap_or_default()
            .iter()
            .rev()
            .find(|&&(_, _, starts)| starts)
            .map(|&(index, _, _)| index)
            .filter(|&index| index < lo)?;
        if opened >= self.on_disk {
            let at = self
                .tail
                .binary_search_by_key(&opened, |(index, _)| *index)
                .ok()?;
            return ask_of(&self.tail.get(at)?.1);
        }
        let read = self.reader.as_ref()?.range(opened, opened + 1).ok()?;
        ask_of(&read.first()?.1)
    }
}

/// The person's ask a prompt was filed under.
fn ask_of(event: &ChatEvent) -> Option<u64> {
    (event.kind == ChatEventKind::Prompt)
        .then(|| event.payload.get("ask").and_then(Value::as_u64))
        .flatten()
}

impl Replay {
    /// The events of the turns before `before`, from the history on disk, or
    /// from the replay when the chat keeps none.
    #[cfg(any(test, feature = "testing"))]
    pub fn page(&self, before: u64, turns: usize) -> Result<Page, String> {
        let planned = self.plan(
            PageOf::Before(before),
            turns.clamp(1, super::super::MAX_PAGE_TURNS),
        )?;
        let mut events = match &planned.reader {
            Some(reader) => reader
                .range(planned.lo, planned.hi)
                .map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        events.extend(planned.held);
        Ok(self.with_spawns(Page {
            events,
            older_before: planned.beyond.then_some(planned.lo),
            first: planned.lo,
        }))
    }

    /// The events of the turns `side` asks for, as many as `turns` while their events stay
    /// under the page's size: whole turns, or from the nearest point inside a turn too big for
    /// a page of its own.
    pub(in super::super) fn plan(&self, side: PageOf, turns: usize) -> Result<Planned, String> {
        let reader = self
            .history
            .as_ref()
            .filter(|history| history.first().is_some())
            .map(History::reader)
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        let (first, on_disk) = reader.as_ref().map_or_else(
            || {
                let first = self
                    .entries
                    .front()
                    .map_or(self.next_index, |entry| entry.index);
                (first, first)
            },
            Reader::span,
        );
        let mut points: Vec<(u64, u64, bool)> = reader.iter().flat_map(Reader::points).collect();
        let mut end = reader.as_ref().map_or(0, Reader::bytes);
        for entry in self.entries.iter().filter(|entry| entry.index >= on_disk) {
            if entry.point || entry.starts_turn {
                points.push((entry.index, end, entry.starts_turn));
            }
            end += entry.bytes as u64;
        }
        let next = self.next_index;
        let budget = PAGE_BYTES;
        let turn_budget = MAX_REPLAY_BYTES as u64;
        let forward = |from: u64| {
            let point_start = points
                .iter()
                .rev()
                .find(|(index, _, _)| *index <= from)
                .map_or((first, 0), |&(index, at, _)| (index, at));
            let start = points
                .iter()
                .rev()
                .find(|(index, _, starts)| *index <= from && *starts)
                .map(|&(index, at, _)| (index, at))
                .filter(|&(_, at)| point_start.1.saturating_sub(at) <= turn_budget)
                .unwrap_or(point_start);
            let mut hi = next;
            let mut last_turn = None;
            let mut counted = 0;
            for &(index, at, starts) in points.iter().filter(|(index, _, _)| *index > start.0) {
                if index <= from {
                    continue;
                }
                let span = at.saturating_sub(start.1);
                if starts {
                    counted += 1;
                    if counted >= turns || span > budget {
                        hi = if span <= turn_budget {
                            index
                        } else {
                            last_turn.unwrap_or(index)
                        };
                        break;
                    }
                    last_turn = Some(index);
                } else if span > if counted == 0 { turn_budget } else { budget } {
                    hi = last_turn.unwrap_or(index);
                    break;
                }
            }
            (start.0, hi, hi < next)
        };
        let (lo, hi, beyond) = match side {
            PageOf::Before(before) => {
                let before = before.min(next);
                let after = |turn: bool| {
                    points
                        .iter()
                        .find(|(index, _, starts)| *index >= before && (*starts || !turn))
                        .map(|&(index, at, _)| (index, at))
                };
                let turn_end = after(true).unwrap_or((next, end));
                let (hi, to) = match after(false) {
                    Some(point) if turn_end.1.saturating_sub(point.1) <= turn_budget => turn_end,
                    Some(point) => point,
                    None => (next, end),
                };
                let earlier: Vec<&(u64, u64, bool)> = points
                    .iter()
                    .rev()
                    .filter(|(index, _, _)| *index < before)
                    .collect();
                let (mut turn, mut piece, mut counted) = (None, None, 0);
                for &&(index, at, starts) in &earlier {
                    let limit = if turn.is_none() { turn_budget } else { budget };
                    if to.saturating_sub(at) > limit {
                        break;
                    }
                    piece = Some(index);
                    if starts {
                        turn = Some(index);
                        counted += 1;
                        if counted >= turns {
                            break;
                        }
                    }
                }
                let lo = turn
                    .or(piece)
                    .or_else(|| earlier.first().map(|point| point.0))
                    .unwrap_or(first);
                (lo, hi, lo > first)
            }
            PageOf::After(after) => forward(after.saturating_add(1)),
            PageOf::From(from) => forward(from),
        };
        let opened = (points.iter().rev())
            .find(|(index, _, starts)| *index <= lo && *starts)
            .map(|(index, _, _)| *index)
            .filter(|index| *index < lo);
        let held = |index: u64| {
            (self
                .entries
                .binary_search_by_key(&index, |entry| entry.index))
            .ok()
            .and_then(|at| self.entries.get(at))
        };
        let (ask, prompt) = match opened.map(|index| (index, held(index))) {
            Some((_, Some(entry))) => (ask_of(&entry.event), None),
            Some((index, None)) => (None, Some(index)),
            None => (None, None),
        };
        let held = self
            .entries
            .iter()
            .filter(|entry| entry.index >= on_disk && (lo..hi).contains(&entry.index))
            .filter(|entry| entry.event.kind != ChatEventKind::PermissionRequest)
            .map(|entry| (entry.index, entry.event.clone()))
            .collect();
        Ok(Planned {
            reader,
            lo,
            hi,
            held,
            beyond,
            ask,
            prompt,
        })
    }

    /// Snapshots the history reader, point index, and unflushed tail once for a full-session find.
    pub(in super::super) fn find_source(&self) -> Result<FindSource, String> {
        let reader = self
            .history
            .as_ref()
            .filter(|history| history.first().is_some())
            .map(History::reader)
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        let (first, on_disk) = reader.as_ref().map_or_else(
            || {
                let first = self
                    .entries
                    .front()
                    .map_or(self.next_index, |entry| entry.index);
                (first, first)
            },
            Reader::span,
        );
        let mut points: Vec<(u64, u64, bool)> = reader.iter().flat_map(Reader::points).collect();
        let mut end_bytes = reader.as_ref().map_or(0, Reader::bytes);
        let mut tail = Vec::new();
        for entry in self.entries.iter().filter(|entry| entry.index >= on_disk) {
            if entry.point || entry.starts_turn {
                points.push((entry.index, end_bytes, entry.starts_turn));
            }
            end_bytes += entry.bytes as u64;
            if entry.event.kind != ChatEventKind::PermissionRequest {
                tail.push((entry.index, entry.event.clone()));
            }
        }
        Ok(FindSource {
            reader,
            first,
            on_disk,
            next: self.next_index,
            end_bytes,
            points,
            tail,
        })
    }

    /// The person's ask the turn the events held start inside of answers, when the prompt that
    /// opened it is no longer held. Reads the disk, so it blocks.
    pub(in super::super) fn held_ask(&self) -> Option<u64> {
        let front = self.entries.front().filter(|entry| !entry.starts_turn)?;
        let reader = self.history.as_ref()?.reader().ok()??;
        let prompt = (reader.points())
            .filter(|(index, _, starts)| *starts && *index < front.index)
            .last()?
            .0;
        ask_of(&reader.range(prompt, prompt + 1).ok()?.first()?.1)
    }

    /// `page` with the starts of the subagents it speaks of that began before it.
    pub(in super::super) fn with_spawns(&self, mut page: Page) -> Page {
        let spawns: Vec<(u64, ChatEvent)> = self
            .spawns_before(page.events.iter().map(|(_, event)| event), page.first)
            .into_iter()
            .map(|(index, event)| (index, event.clone()))
            .collect();
        page.events.splice(0..0, spawns);
        page
    }
}
