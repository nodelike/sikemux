//! Find in a chat: ⌘F opens a bar over the transcript, which marks every place the text
//! is found in the rows held and brings the one the reader is on into view. The core finds
//! across the whole chat, held or not: it counts the places, and stepping past the rows held
//! brings in the rows around the next one.

use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AppContext, Context, Entity, Focusable, Subscription, Window};
use gpui_transcript::Query;
use sikemux_calls::chat_find::FindAnswer;
use sikemux_calls::chat_find::FindAt;
use sikemux_calls::chat_find::FindDirection;
use sikemux_calls::chat_find::FindHit;
use sikemux_calls::chat_find::FindParams;

use crate::core::ChatAsk;
use crate::ui::FindBar;
use crate::workbench::Workbench;

/// Places found the core is asked for at a time.
const HITS: usize = 1000;
/// Counting stops here when a huge chat still has more beyond it, and the bar says 999+.
const MOST_COUNTED: u64 = 1000;

pub struct Finding {
    input: Entity<InputState>,
    match_case: bool,
    whole_word: bool,
    whole: WholeChat,
    _typed: Subscription,
}

/// Stable identity of a match inside the chat, independent of volatile indices.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MatchAnchor {
    row: String,
    part: String,
    nth: usize,
}

/// What the core found across the whole chat for the query the bar holds.
#[derive(Default)]
struct WholeChat {
    /// The number of the bar's last ask, so an answer to an older query is let go.
    asked: u64,
    /// Places found, newest first, and where the core goes on from.
    hits: Vec<FindHit>,
    next: Option<FindAt>,
    /// Stable identity of the active match once landed or stepped to.
    anchor: Option<MatchAnchor>,
    /// Whether this query has already landed on its initial match or been navigated.
    landed: bool,
    /// Stepping older went past `hits`, and waits for more.
    stepping: bool,
    /// The ask out is only counting, so its places are not wanted.
    counting: bool,
    counted: u64,
    complete: bool,
}

enum StepAction {
    Waiting,
    Local,
    FetchMore(FindAt),
    JumpTo { hit: FindHit, nth: usize },
}

struct ApplyOutcome {
    jump_to: Option<(FindHit, usize)>,
    resume_step: bool,
    fetch_more: Option<(FindAt, bool)>,
}

static ASKED: AtomicU64 = AtomicU64::new(1);

impl WholeChat {
    /// Which of the places found in its part `hit` is, as the rows' own find counts them.
    fn nth(&self, hit: &FindHit) -> usize {
        self.hits
            .iter()
            .filter(|other| {
                other.row == hit.row && other.part == hit.part && other.range[0] < hit.range[0]
            })
            .count()
    }

    fn anchor_of(&self, index: usize) -> Option<MatchAnchor> {
        let hit = self.hits.get(index)?;
        Some(MatchAnchor {
            row: hit.row.clone(),
            part: hit.part.clone(),
            nth: self.nth(hit),
        })
    }

    /// The place among `hits` for `(row, part, nth)`, without allocating in the common single-hit case.
    fn of(&self, (row, part, nth): (&str, &str, usize)) -> Option<usize> {
        let mut single = None;
        let mut count = 0usize;
        for (idx, hit) in self.hits.iter().enumerate() {
            if hit.row == row && hit.part == part {
                count += 1;
                if count == 1 {
                    single = Some(idx);
                } else {
                    break;
                }
            }
        }
        if count == 0 {
            return None;
        }
        if count == 1 {
            return (nth == 0).then_some(single?);
        }
        let mut in_part: Vec<(usize, usize)> = (self.hits.iter().enumerate())
            .filter(|(_, hit)| hit.row == row && hit.part == part)
            .map(|(at, hit)| (at, hit.range[0]))
            .collect();
        in_part.sort_by_key(|&(_, start)| start);
        in_part.get(nth).map(|&(at, _)| at)
    }

    fn active_index(&self, local: Option<(&str, &str, usize)>) -> Option<usize> {
        self.anchor
            .as_ref()
            .and_then(|anchor| self.of((&anchor.row, &anchor.part, anchor.nth)))
            .or_else(|| local.and_then(|local| self.of(local)))
    }

    /// Incorporates a `chatFind` answer, anchoring to the newest match once and keeping
    /// the active match pinned as older matches arrive.
    fn apply_answer(
        &mut self,
        found: FindAnswer,
        local: Option<(&str, &str, usize)>,
        detached: bool,
    ) -> ApplyOutcome {
        if !std::mem::take(&mut self.counting) {
            self.hits.extend(found.hits);
            self.next = found.next.clone();
        }
        self.counted = self.counted.max(found.counted.matches);
        self.complete = found.counted.complete;
        if self.complete && self.hits.len() as u64 >= self.counted {
            self.next = None;
        }

        let mut jump_to = None;
        if !self.landed && !self.hits.is_empty() {
            let already_on_newest =
                !detached && local.is_some_and(|local| matches!(self.of(local), Some(0) | None));
            if already_on_newest {
                if let Some((row, part, nth)) = local {
                    self.anchor = Some(MatchAnchor {
                        row: row.to_owned(),
                        part: part.to_owned(),
                        nth,
                    });
                    self.landed = true;
                }
            } else if let Some(hit) = self.hits.first().cloned() {
                self.anchor = self.anchor_of(0);
                self.landed = true;
                let nth = self.nth(&hit);
                jump_to = Some((hit, nth));
            }
        }

        let count_on = !self.complete && self.counted < MOST_COUNTED;
        let mut resume_step = false;
        let fetch_more = match (self.hits.is_empty(), self.next.clone()) {
            (true, Some(from)) => Some((from, false)),
            _ if std::mem::take(&mut self.stepping) => {
                resume_step = true;
                None
            }
            _ => found.next.filter(|_| count_on).map(|from| (from, true)),
        };

        ApplyOutcome {
            jump_to,
            resume_step,
            fetch_more,
        }
    }

    /// Computes the next navigation target. `forward == false` (Up / Shift+Enter) moves older
    /// (`(N-1)/N`, ...); `forward == true` (Down / Enter) moves newer and wraps cleanly.
    fn step(&mut self, forward: bool, local: Option<(&str, &str, usize)>) -> StepAction {
        if self.hits.is_empty() {
            return match self.next.is_some() {
                true => {
                    self.stepping = true;
                    StepAction::Waiting
                }
                false => StepAction::Local,
            };
        }
        let here = self.active_index(local);
        let last = self.hits.len() - 1;
        let to = match (here, forward) {
            (None, false) => Some(if last > 0 { 1 } else { 0 }),
            (None, true) => Some(0),
            (Some(0), true) => Some(last),
            (Some(at), true) => Some(at - 1),
            (Some(at), false) if at < last => Some(at + 1),
            (Some(_), false) if self.next.is_none() => Some(0),
            (Some(_), false) => None,
        };
        let Some(to) = to else {
            let Some(from) = self.next.clone() else {
                return StepAction::Waiting;
            };
            if self.anchor.is_none() {
                self.anchor = here.and_then(|at| self.anchor_of(at));
            }
            self.landed = true;
            self.stepping = true;
            self.counting = false;
            return StepAction::FetchMore(from);
        };
        let Some(hit) = self.hits.get(to).cloned() else {
            return StepAction::Waiting;
        };
        self.anchor = self.anchor_of(to);
        self.landed = true;
        let nth = self.nth(&hit);
        StepAction::JumpTo { hit, nth }
    }

    /// The bar's words, `16/16` once counted or `16/16…` while scanning goes on.
    fn label(&self, local: Option<(&str, &str, usize)>) -> Option<String> {
        if self.counted == 0 {
            return None;
        }
        let at = self.active_index(local);
        if !self.complete && self.counted >= MOST_COUNTED {
            let cap = MOST_COUNTED - 1;
            let place = at.map_or(cap, |at| cap.saturating_sub(at as u64).max(1));
            return Some(format!("{place}/999+"));
        }
        let place = at
            .map_or(self.counted, |at| self.counted.saturating_sub(at as u64))
            .max(1);
        let more = if self.complete { "" } else { "…" };
        Some(format!("{place}/{}{more}", self.counted))
    }
}

/// What `chatFind` is asked for `query` in `agent`'s chat, from its newest rows back.
fn find_params(agent: &str, feed: String, query: Query) -> FindParams {
    FindParams {
        agent_id: agent.to_owned(),
        feed,
        query: query.text,
        match_case: query.match_case,
        whole_word: query.whole_word,
        from: None,
        direction: FindDirection::Older,
        limit: Some(HITS),
        count_only: false,
    }
}

impl Workbench {
    /// Opens the find bar of `agent`'s chat, or puts the reader back in it.
    pub fn open_find(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        if chat.finding.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Find in chat")));
            let typed = {
                let agent = agent.to_owned();
                cx.subscribe(&input, move |bench, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        bench.search(&agent, cx);
                    }
                })
            };
            chat.finding = Some(Finding {
                input,
                match_case: false,
                whole_word: false,
                whole: WholeChat::default(),
                _typed: typed,
            });
        }
        if let Some(finding) = &chat.finding {
            finding
                .input
                .update(cx, |input, cx| input.select_all(window, cx));
            finding.input.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.parts.redraw_stage(cx);
    }

    /// Opens `agent`'s find bar on the words it said, as soon as its chat is attached: now,
    /// or when the core's rows for it come. `find` sets the words to look for.
    pub fn find_once_attached(
        &mut self,
        agent: String,
        find: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(find) = find {
            self.chats.finds.insert(agent.clone(), find);
        }
        let attached = (self.chats.open.get(&agent)).is_some_and(|chat| chat.mark.is_some());
        let Some(text) = self.chats.finds.remove(&agent).filter(|_| attached) else {
            return;
        };
        let window = self.window_handle();
        cx.spawn(async move |this, cx| {
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |bench, cx| {
                    bench.open_find(&agent, window, cx);
                    if let Some(finding) = bench.finding_mut(&agent) {
                        let input = finding.input.clone();
                        input.update(cx, |input, cx| input.set_value(text, window, cx));
                    }
                    bench.search(&agent, cx);
                })
            });
        })
        .detach();
    }

    /// Looks for what the bar holds, as its options say, in the rows held and across the chat.
    fn search(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let query = chat.finding.as_ref().map(|finding| Query {
            text: finding.input.read(cx).value().to_string(),
            match_case: finding.match_case,
            whole_word: finding.whole_word,
        });
        let query = query.filter(|query| !query.text.is_empty());
        chat.unfold_for_find(query.is_some(), cx);
        chat.transcript
            .update(cx, |transcript, cx| transcript.find(query.clone(), cx));
        let feed = chat.mark.as_ref().map(|mark| mark.feed.clone());
        let Some(finding) = chat.finding.as_mut() else {
            return;
        };
        finding.whole = WholeChat::default();
        if let (Some(query), Some(feed)) = (query, feed) {
            let params = find_params(agent, feed, query);
            let asked = ASKED.fetch_add(1, Ordering::Relaxed);
            finding.whole.asked = asked;
            self.ask_chat(ChatAsk::Find {
                agent: agent.to_owned(),
                params,
                asked,
            });
        }
        self.parts.redraw_stage(cx);
    }

    /// Takes what the core found, lands on the newest match once if needed without jumping once
    /// anchored, asks it to go on counting until complete or large, and resumes any pending step.
    pub fn found(&mut self, agent: &str, asked: u64, found: FindAnswer, cx: &mut Context<Self>) {
        let (local, detached, feed) = {
            let Some(chat) = self.chats.open.get(agent) else {
                return;
            };
            if chat
                .finding
                .as_ref()
                .is_none_or(|finding| finding.whole.asked != asked)
            {
                return;
            }
            let local = (chat.transcript.read(cx).found_at())
                .map(|(row, part, nth)| (row.to_owned(), part.to_owned(), nth));
            let feed = chat.mark.as_ref().map(|mark| mark.feed.clone());
            (local, chat.detached, feed)
        };
        let local_ref = local
            .as_ref()
            .map(|(row, part, nth)| (row.as_str(), part.as_str(), *nth));
        let Some(outcome) = self
            .finding_mut(agent)
            .filter(|finding| finding.whole.asked == asked)
            .map(|finding| finding.whole.apply_answer(found, local_ref, detached))
        else {
            return;
        };
        if let Some((hit, nth)) = outcome.jump_to {
            self.jump_to_hit(agent, hit, nth, feed, cx);
        }
        if outcome.resume_step {
            self.step_find(agent, false, cx);
        }
        if let (Some((from, counting)), Some(mut params)) =
            (outcome.fetch_more, self.find_params(agent, cx))
        {
            (params.from, params.count_only) = (Some(from), counting);
            let asked = ASKED.fetch_add(1, Ordering::Relaxed);
            if let Some(finding) = self.finding_mut(agent) {
                (finding.whole.asked, finding.whole.counting) = (asked, counting);
            }
            self.ask_chat(ChatAsk::Find {
                agent: agent.to_owned(),
                params,
                asked,
            });
        }
        self.parts.redraw_stage(cx);
    }

    fn jump_to_hit(
        &mut self,
        agent: &str,
        hit: FindHit,
        nth: usize,
        feed: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let held = chat.transcript.read(cx).holds(&hit.row);
        chat.transcript.update(cx, |transcript, cx| {
            let (row, part) = (hit.row.clone().into(), hit.part.clone().into());
            transcript.go_to(row, part, nth, cx)
        });
        if let (false, Some(feed)) = (held, feed) {
            self.ask_chat(ChatAsk::Around {
                agent: agent.to_owned(),
                feed,
                around: hit.from_event,
            });
        }
    }

    fn finding_mut(&mut self, agent: &str) -> Option<&mut Finding> {
        self.chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.finding.as_mut())
    }

    /// What the bar asks `chatFind` for now, without where to go on from.
    fn find_params(&self, agent: &str, cx: &Context<Self>) -> Option<FindParams> {
        let chat = self.chats.open.get(agent)?;
        let finding = chat.finding.as_ref()?;
        let feed = chat.mark.as_ref()?.feed.clone();
        let query = Query {
            text: finding.input.read(cx).value().to_string(),
            match_case: finding.match_case,
            whole_word: finding.whole_word,
        };
        Some(find_params(agent, feed, query))
    }

    fn flip_find(&mut self, agent: &str, flip: fn(&mut Finding), cx: &mut Context<Self>) {
        if let Some(finding) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.finding.as_mut())
        {
            flip(finding);
            self.search(agent, cx);
        }
    }

    /// Moves to the next place found, newer when `forward`, across the whole chat: within the
    /// rows held, or to rows the core brings in around it.
    fn step_find(&mut self, agent: &str, forward: bool, cx: &mut Context<Self>) {
        let params = self.find_params(agent, cx);
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let local = (chat.transcript.read(cx).found_at())
            .map(|(row, part, nth)| (row.to_owned(), part.to_owned(), nth));
        let feed = chat.mark.as_ref().map(|mark| mark.feed.clone());
        let Some(whole) = chat.finding.as_mut().map(|finding| &mut finding.whole) else {
            return;
        };
        let local_ref = local
            .as_ref()
            .map(|(row, part, nth)| (row.as_str(), part.as_str(), *nth));
        match whole.step(forward, local_ref) {
            StepAction::Waiting => {}
            StepAction::Local => {
                chat.transcript
                    .update(cx, |transcript, cx| transcript.step(forward, cx));
            }
            StepAction::FetchMore(from) => {
                let Some(mut params) = params else {
                    return;
                };
                params.from = Some(from);
                let asked = ASKED.fetch_add(1, Ordering::Relaxed);
                whole.asked = asked;
                self.ask_chat(ChatAsk::Find {
                    agent: agent.to_owned(),
                    params,
                    asked,
                });
            }
            StepAction::JumpTo { hit, nth } => {
                self.jump_to_hit(agent, hit, nth, feed, cx);
                self.parts.redraw_stage(cx);
            }
        }
    }

    /// Closes the bar, takes the marks away, and puts the reader back in the draft.
    pub fn close_find(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        chat.finding = None;
        chat.unfold_for_find(false, cx);
        chat.transcript
            .update(cx, |transcript, cx| transcript.find(None, cx));
        if let Some(composing) = &chat.composer {
            composing.draft.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.parts.redraw_stage(cx);
    }
}

/// The find bar over `agent`'s transcript, while it is open.
pub fn bar(
    agent: &str,
    finding: &Finding,
    found: (usize, usize),
    local: Option<(&str, &str, usize)>,
    cx: &mut Context<Workbench>,
) -> FindBar {
    let label = match (finding.whole.label(local), found) {
        (Some(whole), _) => whole,
        (None, (current, total)) if total > 0 => format!("{}/{total}", current + 1),
        _ if finding.input.read(cx).value().is_empty() => "0/0".to_owned(),
        _ if finding.whole.asked != 0 && !finding.whole.complete => "…".to_owned(),
        _ => t!("No results").to_owned(),
    };
    let this = cx.weak_entity();
    let on = |act: fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>)| {
        let (this, agent) = (this.clone(), agent.to_owned());
        move |window: &mut Window, cx: &mut gpui_kit::App| {
            this.update(cx, |bench, cx| act(bench, &agent, window, cx))
                .ok();
        }
    };
    let step = {
        let (this, agent) = (this.clone(), agent.to_owned());
        move |forward: bool, _: &mut Window, cx: &mut gpui_kit::App| {
            this.update(cx, |bench, cx| bench.step_find(&agent, forward, cx))
                .ok();
        }
    };
    FindBar::new(&finding.input, label)
        .match_case(
            finding.match_case,
            on(|bench, agent, _, cx| {
                bench.flip_find(agent, |finding| finding.match_case ^= true, cx)
            }),
        )
        .whole_word(
            finding.whole_word,
            on(|bench, agent, _, cx| {
                bench.flip_find(agent, |finding| finding.whole_word ^= true, cx)
            }),
        )
        .on_step(step)
        .on_close(on(|bench, agent, window, cx| {
            bench.close_find(agent, window, cx)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_calls::chat_find::{FindCounted, FindScanned};

    fn hit(event: u64, row: &str, part: &str, start: usize) -> FindHit {
        FindHit {
            row: row.to_owned(),
            from_event: event,
            part: part.to_owned(),
            range: [start, start + 5],
            preview: format!("hit {row}:{start}"),
        }
    }

    fn answer(
        hits: Vec<FindHit>,
        matches: u64,
        complete: bool,
        next: Option<FindAt>,
    ) -> FindAnswer {
        FindAnswer {
            hits,
            next,
            scanned: FindScanned::default(),
            counted: FindCounted { matches, complete },
        }
    }

    fn cursor(event: u64, counted: u64) -> FindAt {
        FindAt {
            event,
            part: String::new(),
            offset: 0,
            counted,
        }
    }

    #[test]
    fn initial_search_lands_on_last_match_and_steps_up_and_down_cleanly() {
        let mut whole = WholeChat::default();
        // Newest-first order from core: r16 (newest) .. r1 (oldest).
        let hits: Vec<FindHit> = (1..=16u64)
            .rev()
            .map(|n| hit(n * 10, &format!("r{n}"), "p0", 0))
            .collect();
        let outcome =
            whole.apply_answer(answer(hits, 16, true, None), Some(("r16", "p0", 0)), false);
        // Local transcript already landed on r16 (newest), so no redundant jump.
        assert!(outcome.jump_to.is_none());
        assert_eq!(
            whole.label(Some(("r16", "p0", 0))).as_deref(),
            Some("16/16")
        );

        // Press Up (forward = false): 16/16 -> 15/16 -> 14/16.
        match whole.step(false, Some(("r16", "p0", 0))) {
            StepAction::JumpTo { hit, nth } => {
                assert_eq!(hit.row, "r15");
                assert_eq!(nth, 0);
            }
            _ => panic!("expected jump to r15"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("15/16"));

        match whole.step(false, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r14"),
            _ => panic!("expected jump to r14"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("14/16"));

        // Press Down (forward = true): 14/16 -> 15/16 -> 16/16 -> wraps to 1/16 -> 2/16.
        match whole.step(true, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r15"),
            _ => panic!("expected jump to r15"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("15/16"));

        match whole.step(true, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r16"),
            _ => panic!("expected jump to r16"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("16/16"));

        match whole.step(true, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r1"),
            _ => panic!("expected wrap to oldest match r1"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("1/16"));

        match whole.step(true, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r2"),
            _ => panic!("expected advance to r2"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("2/16"));

        // Press Up from 1/16 wraps cleanly back to 16/16.
        whole.step(false, None); // back to r1 (1/16)
        assert_eq!(whole.label(None).as_deref(), Some("1/16"));
        match whole.step(false, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r16"),
            _ => panic!("expected wrap to newest match r16"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("16/16"));
    }

    #[test]
    fn prepending_older_matches_keeps_active_anchor_pinned_without_jumping() {
        let mut whole = WholeChat::default();
        // First chunk: 16 newest matches (r393..r378), more history remains.
        let chunk1: Vec<FindHit> = (378..=393u64)
            .rev()
            .map(|n| hit(n * 10, &format!("r{n}"), "p0", 0))
            .collect();
        let outcome1 = whole.apply_answer(
            answer(chunk1, 16, false, Some(cursor(3780, 16))),
            Some(("r393", "p0", 0)),
            false,
        );
        assert!(outcome1.jump_to.is_none());
        assert_eq!(
            whole.label(Some(("r393", "p0", 0))).as_deref(),
            Some("16/16…")
        );

        // User presses Up once to inspect r392 (15/16…).
        match whole.step(false, Some(("r393", "p0", 0))) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r392"),
            _ => panic!("expected jump to r392"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("15/16…"));

        // Older history finishes scanning with 377 more matches (total 393).
        let chunk2: Vec<FindHit> = (1..=377u64)
            .rev()
            .map(|n| hit(n * 10, &format!("r{n}"), "p0", 0))
            .collect();
        let outcome2 = whole.apply_answer(answer(chunk2, 393, true, None), None, false);
        // Must NOT jump away from r392!
        assert!(outcome2.jump_to.is_none());
        assert_eq!(
            whole.anchor,
            Some(MatchAnchor {
                row: "r392".into(),
                part: "p0".into(),
                nth: 0,
            })
        );
        // Counter shifts cleanly from 15/16… -> 392/393.
        assert_eq!(whole.label(None).as_deref(), Some("392/393"));
    }

    #[test]
    fn zero_local_matches_lands_once_on_most_recent_older_match_and_stays_pinned() {
        let mut whole = WholeChat::default();
        // First chunk scanned recent window and found 0 matches, more history remains.
        let outcome1 =
            whole.apply_answer(answer(vec![], 0, false, Some(cursor(500, 0))), None, false);
        assert!(outcome1.jump_to.is_none());
        assert_eq!(outcome1.fetch_more, Some((cursor(500, 0), false)));

        // Second chunk finds 3 older matches (r30, r20, r10), still more history behind.
        let chunk2 = vec![
            hit(300, "r30", "p0", 4),
            hit(200, "r20", "p0", 4),
            hit(100, "r10", "p0", 4),
        ];
        let outcome2 =
            whole.apply_answer(answer(chunk2, 3, false, Some(cursor(100, 3))), None, false);
        // Lands cleanly on r30 (the most recent match found).
        let (landed_hit, landed_nth) = outcome2.jump_to.expect("should land on r30");
        assert_eq!(landed_hit.row, "r30");
        assert_eq!(landed_nth, 0);
        assert_eq!(whole.label(None).as_deref(), Some("3/3…"));

        // Third chunk (count_only) finds 10 even older matches (total 13).
        whole.counting = true;
        let outcome3 = whole.apply_answer(answer(vec![], 13, true, None), None, false);
        assert!(outcome3.jump_to.is_none());
        assert_eq!(whole.anchor.as_ref().map(|a| a.row.as_str()), Some("r30"));
        assert_eq!(whole.label(None).as_deref(), Some("13/13"));
    }

    #[test]
    fn count_only_completion_clears_next_when_all_hits_loaded_and_large_counts_stay_monotonic() {
        let mut whole = WholeChat::default();
        let hits = vec![hit(20, "r2", "p0", 0), hit(10, "r1", "p0", 0)];
        let outcome1 = whole.apply_answer(
            answer(hits, 2, false, Some(cursor(10, 2))),
            Some(("r2", "p0", 0)),
            false,
        );
        assert_eq!(outcome1.fetch_more, Some((cursor(10, 2), true)));

        // Follow-up count_only finds 0 additional hits and marks complete.
        whole.counting = true;
        whole.apply_answer(answer(vec![], 2, true, None), Some(("r2", "p0", 0)), false);
        assert!(whole.next.is_none());
        assert_eq!(whole.label(None).as_deref(), Some("2/2"));

        // Down from 2/2 wraps cleanly to 1/2.
        match whole.step(true, None) {
            StepAction::JumpTo { hit, .. } => assert_eq!(hit.row, "r1"),
            _ => panic!("expected wrap to r1"),
        }
        assert_eq!(whole.label(None).as_deref(), Some("1/2"));

        // Verify 999+ label is monotonic (Up decrements, never inverted).
        whole.counted = MOST_COUNTED;
        whole.complete = false;
        whole.anchor = Some(MatchAnchor {
            row: "r2".into(),
            part: "p0".into(),
            nth: 0,
        });
        assert_eq!(whole.label(None).as_deref(), Some("999/999+"));
        whole.anchor = Some(MatchAnchor {
            row: "r1".into(),
            part: "p0".into(),
            nth: 0,
        });
        assert_eq!(whole.label(None).as_deref(), Some("998/999+"));
    }

    #[gpui::test]
    fn chat_find_bar_arrow_keys_and_buttons_step_and_keep_input_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui_kit::{
            px, size, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
            VisualTestContext,
        };
        use serde_json::json;
        use sikemux_view::device::DeviceView;
        use sikemux_view::layout::{Layout, Pane, PaneKind, ProjectLayout, Tab};
        use sikemux_wire::protocol::{ChatAttachment, ChatMark};
        use tokio::sync::mpsc;

        use crate::core::{Ask, ChatNews, Link, Update};
        use crate::hosts::Place;

        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::chat::install(cx);
        });
        let (updates, from_core) = mpsc::unbounded_channel();
        let (asks, mut asked) = mpsc::unbounded_channel();
        let link = Link {
            updates: from_core,
            asks: asks.into(),
        };
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench: Entity<Workbench> = made.expect("workbench");
        window.update(|window, _| window.activate_window());
        window.simulate_resize(size(px(1200.), px(800.)));

        let mut workspace = sikemux_view::workspace::Workspace::default();
        workspace.projects.push(
            serde_json::from_value(json!({
                "id": "p1",
                "name": "sikemux",
                "path": "/tmp/sikemux",
                "createdAt": 1,
            }))
            .expect("project"),
        );
        workspace.agents.push(
            serde_json::from_value(json!({
                "id": "a1",
                "project": "p1",
                "provider": "claude",
                "title": "Test Agent",
                "cwd": "/tmp/sikemux",
                "permissionMode": "auto",
                "createdAt": 1,
            }))
            .expect("agent"),
        );
        let mut layout = Layout {
            active_project: Some("p1".into()),
            ..Layout::default()
        };
        layout.projects.insert(
            "p1".into(),
            ProjectLayout {
                active: Some("t1".into()),
                tabs: vec![Tab {
                    id: "t1".into(),
                    title: None,
                    pane: Pane::View {
                        id: "v1".into(),
                        kind: PaneKind::Agent,
                        target: "a1".into(),
                    },
                    preview: false,
                }],
            },
        );
        let mut inbox = sikemux_view::inbox::Inbox::default();
        inbox.agents.push(
            serde_json::from_value(json!({
                "agentId": "a1",
                "cli": "claude",
                "title": "Test Agent",
                "status": "idle",
                "group": "idle",
                "label": "Idle",
                "unread": false,
                "subagents": 0,
                "tasks": 0,
                "busy": false,
                "failed": false,
                "background": false,
                "activeAt": null,
                "face": null,
                "project": "p1",
            }))
            .expect("agent shown"),
        );
        let view = DeviceView {
            workspace,
            sessions: Vec::new(),
            chats: Vec::new(),
            attentions: Vec::new(),
            recent: Vec::new(),
            inbox,
            calls: Vec::new(),
            now: Vec::new(),
            pins: Vec::new(),
            layout: Box::new(layout),
            account: None,
            face_style: Default::default(),
            load: None,
            alerts: Vec::new(),
            updates: None,
            chief_targets: Vec::new(),
            host_kind: Default::default(),
            attention: None,
            swarm_safety: None,
            shed: None,
            voice_call: None,
            thoughts_need_you: 0,
            org_creation: Default::default(),
        };
        updates
            .send(Update::View(Place::This, Box::new(view)))
            .expect("send view");

        let settle = |window: &mut VisualTestContext| {
            for _ in 0..4 {
                window.update(|window, _| window.refresh());
                window.run_until_parked();
            }
        };
        settle(window);

        let rows: Vec<serde_json::Value> = (1..=20u64)
            .map(|n| {
                json!({
                    "id": format!("r{n}"),
                    "role": "assistant",
                    "fromEvent": n * 10,
                    "parts": [{
                        "kind": "text",
                        "id": "p0",
                        "text": format!("Row {n} has a task here\n\n{}", "filler line\n\n".repeat(4)),
                    }]
                })
            })
            .collect();
        let chat_view = json!({
            "head": sikemux_view::chat::ChatHead::default(),
            "rows": rows,
            "subagents": {},
            "olderBefore": null,
        });
        assert!(serde_json::from_value::<sikemux_view::chat::ChatView>(chat_view.clone()).is_ok());
        updates
            .send(Update::Connected("test".into()))
            .expect("connected");
        updates
            .send(Update::Chat(
                "a1".into(),
                ChatNews::Attached(crate::core::ChatAttached::from_wire(ChatAttachment::Live {
                    view: chat_view,
                    mark: ChatMark {
                        feed: "f1".into(),
                        seq: 1,
                    },
                })),
            ))
            .expect("send chat");
        settle(window);
        while asked.try_recv().is_ok() {}

        // Open find bar and type "task"
        window.update(|window, cx| {
            bench.update(cx, |bench, cx| {
                bench.open_find("a1", window, cx);
                if let Some(finding) = bench.finding_mut("a1") {
                    let input = finding.input.clone();
                    input.update(cx, |input, cx| input.set_value("task", window, cx));
                }
                bench.search("a1", cx);
            });
        });
        settle(window);

        let mut find_asked = None;
        while let Ok(ask) = asked.try_recv() {
            if let Ask::Chat(ChatAsk::Find { asked, .. }) = ask {
                find_asked = Some(asked);
            }
        }
        let find_asked = find_asked.expect("expected ChatAsk::Find");

        // Feed core find answer with 1000 hits (newest first: r1000 .. r1), incomplete (999+ case!)
        // Only r981..=r1000 are held in transcript (20 rows).
        let hits: Vec<FindHit> = (1..=1000u64)
            .rev()
            .map(|n| {
                let row = if n > 980 {
                    format!("r{}", n - 980)
                } else {
                    format!("old{n}")
                };
                hit(n * 10, &row, "p0", 12)
            })
            .collect();
        updates
            .send(Update::Chat(
                "a1".into(),
                ChatNews::Found {
                    asked: find_asked,
                    found: answer(hits, 1000, false, Some(cursor(10, 1000))),
                },
            ))
            .expect("send found");
        settle(window);

        // Also force away=true via hold_place and close right rail so scrollbar + chat-latest-shown + rail_edge are all active!
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.rails.tab_open = false;
                if let Some(chat) = bench.chats.open.get("a1") {
                    chat.hold_place(cx);
                }
                bench.parts.redraw_stage(cx);
                cx.notify();
            });
        });
        settle(window);

        // Let spring animations finish completely
        window
            .background_executor
            .advance_clock(std::time::Duration::from_secs(2));
        settle(window);

        let snap_bounds = |window: &mut VisualTestContext, id: &str| {
            window.update(|window, _| {
                gpui_base::test_support::snapshots(window)
                    .into_iter()
                    .filter(|el| el.visible())
                    .filter(|el| el.path().iter().any(|p| p.to_string() == id))
                    .map(|el| (el.path().to_vec(), el.bounds()))
                    .collect::<Vec<_>>()
            })
        };

        let settle = |window: &mut VisualTestContext| {
            for _ in 0..4 {
                window.update(|window, cx| {
                    window.simulate_next_frame(cx);
                    window.draw(cx).clear(cx);
                });
                window.run_until_parked();
            }
        };

        let click_button = |window: &mut VisualTestContext, id: &str| {
            let buttons = snap_bounds(window, id);
            assert_eq!(buttons.len(), 1, "expected exactly one `{id}` button");
            let pos = buttons[0].1.center();
            window.simulate_event(MouseMoveEvent {
                position: pos,
                pressed_button: None,
                modifiers: Modifiers::none(),
            });
            settle(window);
            window.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            });
            settle(window);
            window.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::none(),
                click_count: 1,
            });
            settle(window);
        };

        let state_now = |window: &mut VisualTestContext| {
            window.update(|window, cx| {
                let bench = bench.read(cx);
                let chat = bench.chats.open.get("a1").expect("open chat");
                let transcript = chat.transcript.read(cx);
                let local = transcript
                    .found_at()
                    .map(|(r, p, n)| (r.to_owned(), p.to_owned(), n));
                let local_ref = local.as_ref().map(|(r, p, n)| (r.as_str(), p.as_str(), *n));
                let finding = chat.finding.as_ref();
                let label = finding.and_then(|f| f.whole.label(local_ref));
                let input_focused =
                    finding.is_some_and(|f| f.input.read(cx).focus_handle(cx).is_focused(window));
                let scroll_item = transcript.list().logical_scroll_top().item_ix;
                (label, local.map(|(r, _, _)| r), input_focused, scroll_item)
            })
        };

        // Start at 999/999+ and step 9 times with the Up arrow key to reach 990/999+.
        assert_eq!(state_now(window).0.as_deref(), Some("999/999+"));
        for _ in 0..9 {
            window.simulate_keystrokes("up");
            settle(window);
        }
        let (label, row, focused, scroll_at_990) = state_now(window);
        assert_eq!(label.as_deref(), Some("990/999+"));
        assert_eq!(row.as_deref(), Some("r11"));
        assert!(focused, "find input should stay focused after Up key");

        // Down arrow key steps newer to 991/999+, Up arrow key steps back to 990/999+.
        window.simulate_keystrokes("down");
        settle(window);
        assert_eq!(state_now(window).0.as_deref(), Some("991/999+"));
        assert_eq!(state_now(window).1.as_deref(), Some("r12"));

        window.simulate_keystrokes("up");
        settle(window);
        assert_eq!(state_now(window).0.as_deref(), Some("990/999+"));
        assert_eq!(state_now(window).1.as_deref(), Some("r11"));

        // Clicking the Up button steps older to 989/999+, scrolls, and keeps input focus.
        click_button(window, "find-previous");
        let (label, row, focused, scroll_at_989) = state_now(window);
        assert_eq!(label.as_deref(), Some("989/999+"));
        assert_eq!(row.as_deref(), Some("r10"));
        assert!(
            focused,
            "clicking find-previous must not steal focus from the find input"
        );
        assert!(
            scroll_at_989 < scroll_at_990,
            "transcript should scroll toward older match: {scroll_at_989} < {scroll_at_990}"
        );

        // Keyboard navigation still works right after clicking the arrow button.
        window.simulate_keystrokes("shift-enter");
        settle(window);
        assert_eq!(state_now(window).0.as_deref(), Some("988/999+"));
        assert_eq!(state_now(window).1.as_deref(), Some("r9"));

        window.simulate_keystrokes("enter");
        settle(window);
        assert_eq!(state_now(window).0.as_deref(), Some("989/999+"));
        assert_eq!(state_now(window).1.as_deref(), Some("r10"));

        // Clicking the Down button steps newer to 990/999+ and keeps input focus.
        click_button(window, "find-next");
        let (label, row, focused, _) = state_now(window);
        assert_eq!(label.as_deref(), Some("990/999+"));
        assert_eq!(row.as_deref(), Some("r11"));
        assert!(
            focused,
            "clicking find-next must not steal focus from the find input"
        );

        // Clicking Aa / W toggles also preserves input focus, and Escape still closes the bar.
        click_button(window, "find-case");
        assert!(
            state_now(window).2,
            "clicking find-case must not steal focus from the find input"
        );
        click_button(window, "find-word");
        assert!(
            state_now(window).2,
            "clicking find-word must not steal focus from the find input"
        );

        window.simulate_keystrokes("escape");
        settle(window);
        window.update(|_, cx| {
            let chat = bench.read(cx).chats.open.get("a1").expect("open chat");
            assert!(chat.finding.is_none(), "Escape should close the find bar");
        });
    }
}
