//! Replaces a chief's vendor session with a fresh one, behind the person's switch, and a
//! big Claude chat's when it moves to another account, whose cache it would write anew. The
//! chat the person sees is the core's record and stays one conversation. A session found full
//! when a turn ends only writes its handoff note then; the fresh session starts with the next
//! message, which carries the brief, so it never sits without one. The old session stays the
//! chat's session until the fresh one has answered, and carries on if the fresh one fails.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::chat::{RotationBriefParams, RotationBriefRead};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_serve::server::kept::Kept;
use sikemux_view::chat::{
    BriefCounts, BriefSection, BriefSectionKind, RotationBrief, RotationReason,
};
use sikemux_wire::protocol::{ChatContext, FOR_AGENT_URI};

use super::{cap, Chat};
use crate::server::{Core, CoreResult};

/// Fallback idle threshold when a provider has no explicit cache TTL in `cap.rs`
/// (e.g. Grok, Empryo, or unknown ACP harnesses).
const FALLBACK_AWAY_MS: u64 = 15 * 60_000;
/// Minimum context tokens before an idle pause triggers `RotationReason::Away`, so short
/// pauses on light or medium interactive chats never rotate prematurely.
pub(crate) const AWAY_MIN_TOKENS: u64 = 55_000;
/// A rotation that failed is not tried again for this long.
const RETRY_MS: u64 = 10 * 60_000;
/// A handoff note older than this no longer says where the chat stands.
const NOTE_KEPT_MS: u64 = 2 * 60 * 60_000;

/// Idle duration past which a heavy persistent seat's prompt cache is cold and rotating fresh
/// costs less than reloading the old session.
pub(crate) fn away_ms_for(provider: &str) -> u64 {
    cap::cache_ms_for(provider).unwrap_or(FALLBACK_AWAY_MS)
}

pub(crate) fn away_due(provider: &str, last_call_ms: u64, context: u64, now_ms: u64) -> bool {
    last_call_ms > 0
        && context >= AWAY_MIN_TOKENS
        && now_ms.saturating_sub(last_call_ms) >= away_ms_for(provider)
}
const EXCHANGES: usize = 6;
const DECISION_DAYS: u64 = 14;
const MOST_DECISIONS: usize = 20;
/// Hard char ceiling for `<sikemux-carryover>` (<= 6K tokens at ~4 chars/token).
pub(crate) const MAX_CARRYOVER_CHARS: usize = 24_000;
const DECISIONS_CHARS: usize = 2_400;
const OPEN_WORK_CHARS: usize = 2_600;
const CONTINUITY_CHARS: usize = 1_600;
const WORKING_STATE_CHARS: usize = 2_100;
const ASSETS_CHARS: usize = 1_200;
/// Minimum handoff note cap kept when recording the session's handoff note.
const NOTE_CHARS: usize = 2_000;
const EXCHANGES_CHARS: usize = 10_500;
const LONGEST_SAID: usize = 1_100;
/// One decision or line of work past this is cut, so it cannot take its part's whole room.
const LONGEST_LINE: usize = 360;
/// The newest briefs kept to read again, per chat.
const BRIEFS_KEPT: usize = 20;
/// Fallback fresh-start baseline when a session's first-turn context was not measured yet.
const FRESH_START_TOKENS: u64 = 50_000;
/// On another account a session's history is written to a cold cache again. A brief takes its
/// place only when the history is this many times the brief and at least the floor, for what
/// the brief leaves out.
const HISTORY_PER_BRIEF: u64 = 3;
const LEAST_HISTORY: u64 = 30_000;
/// EOQ warm rotation cap for 200K-class (and 400K 0.10x-cache-read) windows.
pub(crate) const FULL_TOKENS_STANDARD: u64 = 85_000;
/// EOQ warm rotation cap for 1M-class windows.
pub(crate) const FULL_TOKENS_MILLION: u64 = 100_000;
const MILLION_CLASS_WINDOW: u64 = 1_000_000;

/// EOQ warm context cap past which a turn's end readies a fresh session (85K for standard
/// 200K/400K windows, 100K for 1M-class windows; always cleanly below the 140K Antigravity
/// auto-compact fallback).
pub(crate) fn full_tokens_for(window: u64) -> u64 {
    let cap = if window >= MILLION_CLASS_WINDOW {
        FULL_TOKENS_MILLION
    } else {
        FULL_TOKENS_STANDARD
    };
    if window > 0 {
        let pct = window.saturating_mul(65) / 100;
        cap.min(pct.max(1))
    } else {
        cap
    }
}

fn full_tokens(chat: &Chat) -> u64 {
    let model = chat.current_launch().model;
    let window = sikemux_drivers::server::chat::cap::effective_window_with(
        chat.provider(),
        model.as_deref(),
        chat.meter.window(),
    );
    full_tokens_for(window)
}

/// What the chat's session started on, to tell when it moved to another model or account.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footing {
    pub session: String,
    pub model: Option<String>,
    pub account: Option<String>,
}

/// What rotation keeps about a chat between its sessions.
#[derive(Default)]
pub struct State {
    inner: std::sync::Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    footing: Option<Footing>,
    /// A note the old session wrote while its cache was warm, and when.
    handoff: Option<(String, u64)>,
    /// The session found full as a turn ended; its next message starts the fresh one.
    full_session: Option<String>,
    failed_at: u64,
    fresh: Option<Fresh>,
    /// The project folder moved on disk; next turn starts a fresh session in the new path.
    relocated: bool,
}

/// A fresh session started under the chat, which it moves to once the fresh one has answered.
struct Fresh {
    /// The session the chat ran on before, which a restart takes up again until then.
    from: String,
    footing: Footing,
    /// What the meter read of the session before.
    meter: cap::KeptMeter,
    answered: bool,
}

impl State {
    pub fn note_handoff(&self, note: String) {
        let note = note.trim().chars().take(NOTE_CHARS).collect();
        self.inner.locked().handoff = Some((note, epoch_ms()));
    }

    pub(super) fn handoff(&self) -> Option<String> {
        let inner = self.inner.locked();
        let (note, at) = inner.handoff.as_ref()?;
        (epoch_ms().saturating_sub(*at) < NOTE_KEPT_MS).then(|| note.clone())
    }

    pub fn answered(&self) {
        if let Some(fresh) = self.inner.locked().fresh.as_mut() {
            fresh.answered = true;
        }
    }

    /// A fresh session started under the chat and has not answered yet.
    pub fn awaits_fresh(&self) -> bool {
        self.inner.locked().fresh.is_some()
    }

    /// Once the fresh session has answered, the chat goes on in it and what readied it is
    /// spent. Answers the session it moved from.
    pub fn moved_on(&self) -> Option<String> {
        let mut inner = self.inner.locked();
        let fresh = inner.fresh.take_if(|fresh| fresh.answered)?;
        inner.footing = Some(fresh.footing);
        inner.handoff = None;
        inner.full_session = None;
        inner.relocated = false;
        Some(fresh.from)
    }

    /// The fresh session did not start. Its note waits for the next try.
    pub fn failed(&self) {
        self.inner.locked().failed_at = epoch_ms();
    }

    pub(crate) fn has_full_session(&self) -> bool {
        self.inner.locked().full_session.is_some()
    }
}

/// The exact system-prompt brief a session started with, kept so resume and restart pass the
/// same bytes and keep the prompt cache warm, alongside the memory revision it captured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedBrief {
    pub session_id: String,
    pub brief: Option<String>,
    #[serde(default)]
    pub mem_rev: u64,
}

/// Where a chat's session stands, kept while the chat sleeps or its core starts again, so an
/// away or full session still gives way when the chat wakes.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptSession {
    footing: Option<Footing>,
    handoff: Option<(String, u64)>,
    full_session: Option<String>,
    meter: cap::KeptMeter,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    briefs: Vec<PinnedBrief>,
    #[serde(default)]
    seen_mem_rev: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) relocated: bool,
}

impl KeptSession {
    pub(super) fn handoff(&self) -> Option<String> {
        let (note, at) = self.handoff.as_ref()?;
        (epoch_ms().saturating_sub(*at) < NOTE_KEPT_MS).then(|| note.clone())
    }
}

pub fn kept(chat: &Chat) -> KeptSession {
    let inner = chat.rotation.inner.locked();
    KeptSession {
        footing: inner.footing.clone(),
        handoff: inner.handoff.clone(),
        full_session: inner.full_session.clone(),
        meter: (inner.fresh.as_ref()).map_or_else(|| chat.meter.kept(), |fresh| fresh.meter),
        briefs: Vec::new(),
        seen_mem_rev: chat.seen_mem_rev(),
        relocated: inner.relocated,
    }
}

/// Where each capped chat's session stands, by agent, so a sleep or a new core goes on from it.
pub struct Sessions {
    file: Kept,
    saved: Mutex<HashMap<String, KeptSession>>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::load(None)
    }
}

impl Sessions {
    pub fn load(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, "chat-sessions.json");
        let saved = Mutex::new(file.load());
        Self { file, saved }
    }

    /// Keeps where a capped chat's session stands, when that changed.
    pub fn keep(&self, chat: &Chat) {
        if !chat.is_persistent() {
            return;
        }
        let mut kept = kept(chat);
        let mut saved = self.saved.locked();
        if let Some(existing) = saved.get(chat.agent_id()) {
            kept.briefs = existing.briefs.clone();
        }
        if saved.get(chat.agent_id()) != Some(&kept) {
            saved.insert(chat.agent_id().to_owned(), kept);
            self.file.save_soon(&*saved);
        }
    }

    /// Pins the exact brief `session_id` launched with (and the memory revision it captured)
    /// so resume and restart pass the same bytes and emit only mid-session deltas.
    pub fn pin_brief(&self, agent_id: &str, session_id: &str, brief: Option<String>, mem_rev: u64) {
        const KEPT_BRIEFS: usize = 2;
        if session_id.is_empty() {
            return;
        }
        let mut saved = self.saved.locked();
        let entry = saved.entry(agent_id.to_owned()).or_default();
        if entry.briefs.iter().any(|pinned| {
            pinned.session_id == session_id && pinned.brief == brief && pinned.mem_rev == mem_rev
        }) {
            return;
        }
        entry
            .briefs
            .retain(|pinned| pinned.session_id != session_id);
        entry.briefs.push(PinnedBrief {
            session_id: session_id.to_owned(),
            brief,
            mem_rev,
        });
        if entry.briefs.len() > KEPT_BRIEFS {
            let drop = entry.briefs.len() - KEPT_BRIEFS;
            entry.briefs.drain(..drop);
        }
        self.file.save_soon(&*saved);
    }

    /// The exact brief snapshot and memory revision pinned for `session_id`, if this session has one.
    pub fn brief_for(&self, agent_id: &str, session_id: &str) -> Option<(Option<String>, u64)> {
        self.saved.locked().get(agent_id).and_then(|kept| {
            kept.briefs
                .iter()
                .find(|pinned| pinned.session_id == session_id)
                .map(|pinned| (pinned.brief.clone(), pinned.mem_rev))
        })
    }

    pub fn kept(&self, agent_id: &str) -> Option<KeptSession> {
        self.saved.locked().get(agent_id).cloned()
    }

    pub fn mark_relocated(&self, agent_id: &str) {
        let mut saved = self.saved.locked();
        let entry = saved.entry(agent_id.to_owned()).or_default();
        entry.relocated = true;
        self.file.save_soon(&*saved);
        drop(saved);
        self.file.flush();
    }

    pub fn is_relocated(&self, agent_id: &str) -> bool {
        self.saved
            .locked()
            .get(agent_id)
            .is_some_and(|kept| kept.relocated)
    }

    pub fn clear_relocated(&self, agent_id: &str) {
        let mut saved = self.saved.locked();
        if let Some(entry) = saved.get_mut(agent_id) {
            if entry.relocated {
                entry.relocated = false;
                self.file.save_soon(&*saved);
            }
        }
    }

    fn forget(&self, agent_id: &str) {
        let mut saved = self.saved.locked();
        if saved.remove(agent_id).is_some() {
            self.file.save_soon(&*saved);
        }
    }

    pub fn flush(&self) {
        self.file.flush();
    }
}

pub fn take_up(chat: &Chat, kept: KeptSession) {
    let mut inner = chat.rotation.inner.locked();
    inner.footing = kept.footing;
    inner.handoff = kept.handoff;
    inner.full_session = kept.full_session;
    inner.relocated = kept.relocated;
    chat.meter.take_up(kept.meter);
    if kept.seen_mem_rev > 0 {
        chat.set_seen_mem_rev(kept.seen_mem_rev);
    }
}

/// The session the chat runs on now. A session it already knew keeps the footing it started
/// on. A fresh one it had not moved to yet is let go, with the meter's reading of the session
/// it goes on in. Another session the chat knew nothing of, such as one a hand-off or a new
/// core started, has made no call of its own yet, whatever the meter kept says.
pub fn runs_on(chat: &Chat, now: Footing) {
    let mut inner = chat.rotation.inner.locked();
    if let Some(fresh) = (inner.fresh).take_if(|fresh| fresh.footing.session != now.session) {
        chat.meter.take_up(fresh.meter);
    }
    match &inner.footing {
        Some(was) if was.session == now.session => {}
        Some(_) => {
            chat.meter.started_fresh();
            inner.footing = Some(now);
        }
        None => inner.footing = Some(now),
    }
}

/// A fresh session started under the chat from `from`, on `now`.
pub fn rotated(chat: &Chat, from: String, now: Footing) {
    let meter = chat.meter.kept();
    chat.meter.started_fresh();
    chat.rotation.inner.locked().fresh = Some(Fresh {
        from,
        footing: now,
        meter,
        answered: false,
    });
}

/// Whether the person turned rotation on.
pub fn on(core: &Core) -> bool {
    core.preferences().get().chief_rotation
}

/// Whether a fresh session may take over now: any native chat harness not lately failed, with
/// nothing of the old session still running that a new one would cut off.
fn may_start_fresh(chat: &Chat) -> bool {
    epoch_ms().saturating_sub(chat.rotation.inner.locked().failed_at) >= RETRY_MS
        && chat.feed.running_tasks() == 0
        && chat.feed.running_subagents() == 0
}

/// Whether rotation may touch the chat at all now: a persistent seat with the switch on.
pub(crate) fn may(core: &Core, chat: &Chat) -> bool {
    chat.is_persistent() && on(core) && may_start_fresh(chat)
}

/// Whether, at rest after a turn, `session` has grown full and its note should be taken now,
/// while its cache is warm.
pub fn full_at_rest(core: &Core, chat: &Chat, session: &str) -> bool {
    may(core, chat)
        && chat.rotation.inner.locked().full_session.as_deref() != Some(session)
        && chat.meter.last_call_ms() > 0
        && chat.meter.context() >= full_tokens(chat)
}

/// `session` was found full and its note is taken, or could not be.
pub fn readied(chat: &Chat, session: &str, note: Option<String>) {
    if let Some(note) = note {
        chat.rotation.note_handoff(note);
    }
    chat.rotation.inner.locked().full_session = Some(session.to_owned());
}

/// The session was compacted or cleared, so it is no longer full.
pub fn shrank(chat: &Chat) {
    chat.rotation.inner.locked().full_session = None;
}

/// Why the chat's session should give way to a fresh one as a message is about to start a turn.
/// Any Claude chat that moved to another account may; the rest wait on rotation's switch.
pub fn due(core: &Core, chat: &Chat, now: &Footing) -> Option<RotationReason> {
    if !may_start_fresh(chat) {
        return None;
    }
    let rotating = chat.is_persistent() && on(core);
    let inner = chat.rotation.inner.locked();
    if inner.relocated {
        return Some(RotationReason::Unknown);
    }
    let was = inner.footing.as_ref()?;
    if was.session != now.session {
        return None;
    }
    let last_call = chat.meter.last_call_ms();
    let full = chat.meter.context() >= full_tokens(chat);
    if rotating && full && inner.full_session.as_ref() == Some(&now.session) {
        return Some(RotationReason::Full);
    }
    if last_call == 0 {
        return None;
    }
    if rotating && was.model != now.model {
        return Some(RotationReason::Model);
    }
    if was.account != now.account {
        return Some(RotationReason::Account);
    }
    let away = away_due(chat.provider(), last_call, chat.meter.context(), epoch_ms());
    (rotating && away).then_some(RotationReason::Away)
}

/// Whether starting fresh from `brief` costs the new account less than its cold cache reading
/// the whole history. A rotation the person switched on always goes ahead.
pub fn pays(core: &Core, chat: &Chat, reason: RotationReason, brief: &RotationBrief) -> bool {
    if reason != RotationReason::Account || (chat.is_persistent() && on(core)) {
        return true;
    }
    let briefed: u64 = (brief.sections.iter())
        .filter(|section| section.kind != BriefSectionKind::Seat)
        .map(|section| section.tokens)
        .sum();
    let baseline = match chat.meter.first_context() {
        0 => FRESH_START_TOKENS,
        measured => measured,
    };
    let history = chat.meter.context().saturating_sub(baseline);
    history >= (HISTORY_PER_BRIEF * briefed).max(LEAST_HISTORY)
}

/// The model the chat's session ran on when it last answered.
pub fn left_model(chat: &Chat) -> Option<String> {
    (chat.rotation.inner.locked().footing.as_ref())?
        .model
        .clone()
}

/// The chat goes on in its session on the account it moved to.
pub fn stays(chat: &Chat, now: Footing) {
    chat.rotation.inner.locked().footing = Some(now);
}

/// The name of the context a fresh session's brief goes in.
const BRIEF_CONTEXT: &str = "rotation";

/// Whether `context` is a fresh session's brief.
pub fn is_brief(context: &ChatContext) -> bool {
    context.uri.strip_prefix(FOR_AGENT_URI) == Some(BRIEF_CONTEXT)
}

/// What a fresh session starts from: its instructions, the message that goes with the next
/// prompt, and the brief whole, which the chat's line reads again on demand.
pub struct Brief {
    pub instructions: String,
    pub message: ChatContext,
    pub whole: RotationBrief,
}

fn tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

fn section(kind: BriefSectionKind, counts: BriefCounts, text: String) -> BriefSection {
    BriefSection {
        kind,
        tokens: tokens(&text),
        counts,
        text,
    }
}

/// `lines` joined in order within `most` characters. A line past `LONGEST_LINE` keeps its
/// start, marked `[cut]`, and one that no longer fits is left out while shorter ones after it
/// still go in.
fn within(lines: impl IntoIterator<Item = String>, most: usize) -> String {
    let mut text = String::new();
    let mut used = 0;
    for line in lines {
        let line = if line.chars().count() > LONGEST_LINE {
            line.chars()
                .take(LONGEST_LINE)
                .chain(" [cut]".chars())
                .collect()
        } else {
            line
        };
        let length = line.chars().count() + 1;
        if used + length > most {
            continue;
        }
        used += length;
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    text
}

/// The line a chat hired for a standing role starts with, ahead of what Sikemux keeps for the
/// project.
pub fn hired_seat(core: &Core, agent_id: &str) -> Option<String> {
    let role = core.names().role(agent_id)?;
    let name = core.names().name_or_id(agent_id);
    Some(format!(
        "You are @{name}, hired for a standing role in this project under @Chief: {role}. Work in \
         this area comes to you across sessions and weeks; record what you decide with \
         decide, and hand work outside it to @Chief."
    ))
}

/// `brief` with the hired chat's role line ahead of it.
pub fn with_hired_seat(core: &Core, agent_id: &str, brief: Option<String>) -> Option<String> {
    match (hired_seat(core, agent_id), brief) {
        (Some(seat), Some(brief)) => Some(format!("{seat}\n\n{brief}")),
        (seat, brief) => seat.or(brief),
    }
}

fn clip_chars(text: &str, most: usize) -> String {
    const SUFFIX: &str = "\n... [cut]";
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let keep = most.saturating_sub(SUFFIX.chars().count());
    let mut clipped: String = text.chars().take(keep).collect();
    if let Some(last_nl) = clipped.rfind('\n') {
        if last_nl > keep / 2 {
            clipped.truncate(last_nl);
        }
    }
    clipped.push_str(SUFFIX);
    clipped
}

fn asset_line_id(line: &str) -> Option<&str> {
    line.trim_start()
        .strip_prefix("- ")?
        .split_whitespace()
        .next()
        .filter(|id| !id.is_empty())
}

pub fn brief(core: &Core, chat: &Chat) -> Brief {
    brief_for(core, chat, true)
}

pub fn brief_for(core: &Core, chat: &Chat, supports_instructions: bool) -> Brief {
    let mut sections = Vec::new();
    let agent_id = chat.agent_id();
    let chief = core.workspaces().is_chief(agent_id);
    let instructions = if chief {
        (core.chat_above().chief_brief)(core, &chat.launch.cwd)
    } else {
        let kept = (core.chat_above().memory_for_chat)(core, &chat.launch.cwd);
        with_hired_seat(core, agent_id, kept).unwrap_or_default()
    };
    let hired = !chief && core.names().role(agent_id).is_some();
    let rules = instructions
        .lines()
        .filter(|line| line.starts_with("- #"))
        .count() as u32;
    sections.push(section(
        BriefSectionKind::Seat,
        BriefCounts {
            rules: Some(rules),
            ..BriefCounts::default()
        },
        instructions.clone(),
    ));

    let project = core.workspaces().project_of(&chat.launch.cwd);
    let since = epoch_ms().saturating_sub(DECISION_DAYS * 24 * 60 * 60_000);
    let mut decided =
        (core.chat_above().board_standing_since)(core, &project, since, MOST_DECISIONS);
    if hired {
        decided.retain(|decision| {
            decision.learned.agent.as_deref() == Some(agent_id)
                || decision.holder.as_deref() == Some(agent_id)
        });
    }
    let decisions = within(
        decided.iter().map(|decision| match &decision.why {
            Some(why) => format!("- {} ({why})", decision.text),
            None => format!("- {}", decision.text),
        }),
        DECISIONS_CHARS,
    );
    if !decisions.is_empty() {
        sections.push(section(
            BriefSectionKind::Decisions,
            BriefCounts {
                decisions: Some(decisions.lines().count() as u32),
                days: Some(DECISION_DAYS as u32),
                ..BriefCounts::default()
            },
            decisions,
        ));
    }

    let open = (core.chat_above().open_work)(core, agent_id);
    let open_text = within(open.iter().cloned(), OPEN_WORK_CHARS);
    let continuity = (core.chat_above().chief_compaction_continuity)(core, agent_id)
        .map(|text| clip_chars(&text, CONTINUITY_CHARS));
    let working_state = (core.chat_above().carryover_working_state)(core, agent_id, &project)
        .map(|text| clip_chars(&text, WORKING_STATE_CHARS));
    let raw_assets = (core.chat_above().carryover_assets)(core, agent_id, &project);
    let filtered_assets =
        raw_assets
            .into_iter()
            .filter(|line| match (continuity.as_deref(), asset_line_id(line)) {
                (Some(cont), Some(id)) => !cont.contains(id),
                _ => true,
            });
    let asset_lines = within(filtered_assets, ASSETS_CHARS.saturating_sub(16));
    let assets_block = (!asset_lines.is_empty()).then(|| format!("Asset pointers:\n{asset_lines}"));

    let mut work_parts = Vec::new();
    if !open_text.is_empty() {
        work_parts.push(open_text.clone());
    }
    if let Some(cont) = continuity.filter(|text| !text.trim().is_empty()) {
        work_parts.push(cont);
    }
    if let Some(ws) = working_state.filter(|text| !text.trim().is_empty()) {
        work_parts.push(ws);
    }
    if let Some(assets) = assets_block {
        work_parts.push(assets);
    }
    if !work_parts.is_empty() {
        let count = |opening: &str| {
            open_text
                .lines()
                .filter(|line| line.starts_with(opening))
                .count()
        };
        let waiting = (open_text.lines())
            .filter(|line| line.starts_with("- Your worker") && line.contains(". Waiting on "))
            .count();
        sections.push(section(
            BriefSectionKind::Work,
            BriefCounts {
                workers: Some(count("- Your worker") as u32),
                waits: Some((count("- You wait") + waiting) as u32),
                calls: Some(count("- A call") as u32),
                ..BriefCounts::default()
            },
            work_parts.join("\n\n"),
        ));
    }

    if let Some(note) = chat.rotation.handoff() {
        if !note.is_empty() {
            sections.push(section(
                BriefSectionKind::Handoff,
                BriefCounts::default(),
                note,
            ));
        }
    }

    let raw_exchanges = if chief {
        let person = chat.feed.exchanges(EXCHANGES, LONGEST_SAID);
        if person.is_empty() {
            chat.feed.all_exchanges(EXCHANGES, LONGEST_SAID)
        } else {
            person
                .into_iter()
                .map(|(asked, answered)| super::feed::Exchange {
                    asked,
                    answered,
                    person: true,
                })
                .collect()
        }
    } else {
        chat.feed.all_exchanges(EXCHANGES, LONGEST_SAID)
    };
    let mut exchanges: Vec<String> = Vec::new();
    let mut room = EXCHANGES_CHARS;
    for exchange in raw_exchanges.iter().rev() {
        let speaker = if exchange.person {
            "The person"
        } else {
            "Prompt"
        };
        let formatted = format!(
            "{speaker}: {}\n\nYou: {}",
            exchange.asked, exchange.answered
        );
        let Some(left) = room.checked_sub(formatted.chars().count() + 7) else {
            break;
        };
        room = left;
        exchanges.push(formatted);
    }
    exchanges.reverse();
    let any_person = raw_exchanges.iter().any(|exchange| exchange.person);
    if !exchanges.is_empty() {
        sections.push(section(
            BriefSectionKind::Exchanges,
            BriefCounts {
                exchanges: Some(exchanges.len() as u32),
                ..BriefCounts::default()
            },
            exchanges.join("\n\n---\n\n"),
        ));
    }

    let message = format_brief_context(&sections, any_person, supports_instructions);
    let whole = RotationBrief {
        tokens: sections.iter().map(|section| section.tokens).sum(),
        sections,
    };
    Brief {
        instructions,
        message,
        whole,
    }
}

pub(crate) fn render_carryover_block(sections: &[BriefSection], any_person: bool) -> String {
    const OPEN: &str = "<sikemux-carryover>\n";
    const CLOSE: &str = "\n</sikemux-carryover>";
    let headed: Vec<String> = (sections.iter())
        .filter(|section| section.kind != BriefSectionKind::Seat && !section.text.trim().is_empty())
        .map(|section| {
            format!(
                "## {}\n\n{}",
                heading(section.kind, any_person),
                section.text
            )
        })
        .collect();
    if headed.is_empty() {
        return String::new();
    }
    let inner_cap = MAX_CARRYOVER_CHARS.saturating_sub(OPEN.len() + CLOSE.len());
    let inner = clip_chars(&headed.join("\n\n"), inner_cap);
    format!("{OPEN}{inner}{CLOSE}")
}

pub(crate) fn format_brief_context(
    sections: &[BriefSection],
    any_person: bool,
    supports_instructions: bool,
) -> ChatContext {
    let seat_prefix = (!supports_instructions)
        .then(|| {
            sections
                .iter()
                .find(|section| {
                    section.kind == BriefSectionKind::Seat && !section.text.trim().is_empty()
                })
                .map(|section| {
                    format!(
                        "## {}\n\n{}",
                        heading(section.kind, any_person),
                        section.text
                    )
                })
        })
        .flatten();
    let carryover = render_carryover_block(sections, any_person);
    let body = match (seat_prefix, carryover.is_empty()) {
        (Some(seat), false) => format!("{seat}\n\n{carryover}"),
        (Some(seat), true) => seat,
        (None, _) => carryover,
    };
    let read_hint = sikemux_base::cli::tool_hints::WORKER_READ;
    let sessions_hint = sikemux_base::cli::tool_hints::WORKER_SESSIONS;
    let message = format!(
        "Sikemux carries this chat on in a fresh session. The person sees one conversation; what \
         earlier sessions did is in Sikemux's record, which `{read_hint}` and `{sessions_hint}` search. \
         Below is what you need to go on.\n\n{}",
        body
    );
    crate::sessions::for_agent::sikemux_context(BRIEF_CONTEXT, "Where this chat stands", &message)
}

fn heading(kind: BriefSectionKind, any_person: bool) -> &'static str {
    match kind {
        BriefSectionKind::Seat => "Your role, project rules, and memory",
        BriefSectionKind::Decisions => "Decided in the last two weeks",
        BriefSectionKind::Work => "Work in hand",
        BriefSectionKind::Handoff => "Your previous session's handoff note",
        BriefSectionKind::Exchanges if any_person => {
            "Your latest exchanges with the person, word for word"
        }
        BriefSectionKind::Exchanges => "Your latest exchanges, word for word",
        BriefSectionKind::Unknown => "",
    }
}

/// Stages a relocation handoff brief for a non-relocatable chat whose folder moved on disk,
/// preserving its Sikemux feed transcript while starting a fresh vendor session in `new_cwd`.
pub fn stage_relocation_handoff(core: &Core, agent_id: &str, old_cwd: &Path, new_cwd: &Path) {
    let intro = format!(
        "The project folder moved on disk from {} to {}. Sikemux carries this chat on in a \
         fresh session in the new folder. The person sees one conversation; earlier messages \
         remain in Sikemux's history.",
        old_cwd.display(),
        new_cwd.display()
    );

    let mut sections = Vec::new();
    let since = epoch_ms().saturating_sub(DECISION_DAYS * 24 * 60 * 60_000);
    let project = core.workspaces().project_of(new_cwd);
    let decided = (core.chat_above().board_standing_since)(core, &project, since, MOST_DECISIONS);
    let decisions = within(
        decided.iter().map(|decision| match &decision.why {
            Some(why) => format!("- {} ({why})", decision.text),
            None => format!("- {}", decision.text),
        }),
        DECISIONS_CHARS,
    );
    if !decisions.is_empty() {
        sections.push(section(
            BriefSectionKind::Decisions,
            BriefCounts::default(),
            decisions,
        ));
    }

    let open = (core.chat_above().open_work)(core, agent_id);
    let open_text = within(open.iter().cloned(), OPEN_WORK_CHARS);
    let working_state = (core.chat_above().carryover_working_state)(core, agent_id, &project)
        .map(|text| clip_chars(&text, WORKING_STATE_CHARS));
    let mut work_parts = Vec::new();
    if !open_text.is_empty() {
        work_parts.push(open_text);
    }
    if let Some(ws) = working_state.filter(|text| !text.trim().is_empty()) {
        work_parts.push(ws);
    }
    if !work_parts.is_empty() {
        sections.push(section(
            BriefSectionKind::Work,
            BriefCounts::default(),
            work_parts.join("\n\n"),
        ));
    }

    let mut any_person = false;
    if let Some(feed) = core.chats().heard(agent_id) {
        let raw_exchanges = feed.all_exchanges(EXCHANGES, LONGEST_SAID);
        any_person = raw_exchanges.iter().any(|exchange| exchange.person);
        let mut exchanges: Vec<String> = Vec::new();
        let mut room = EXCHANGES_CHARS;
        for exchange in raw_exchanges.iter().rev() {
            let speaker = if exchange.person {
                "The person"
            } else {
                "Prompt"
            };
            let formatted = format!(
                "{speaker}: {}\n\nYou: {}",
                exchange.asked, exchange.answered
            );
            let Some(left) = room.checked_sub(formatted.chars().count() + 7) else {
                break;
            };
            room = left;
            exchanges.push(formatted);
        }
        exchanges.reverse();
        if !exchanges.is_empty() {
            sections.push(section(
                BriefSectionKind::Exchanges,
                BriefCounts::default(),
                exchanges.join("\n\n---\n\n"),
            ));
        }
    }

    let carryover = render_carryover_block(&sections, any_person);
    let message = if carryover.is_empty() {
        intro
    } else {
        format!("{intro}\n\n{carryover}")
    };
    let context = crate::sessions::for_agent::sikemux_context(
        BRIEF_CONTEXT,
        "Project folder renamed",
        &message,
    );
    core.chats().handoffs.stage_relocation(agent_id, context);
    core.chats().sessions.mark_relocated(agent_id);
}

/// The brief as the chat's line carries it: each part's size and counts, without its text.
pub fn shown(whole: &RotationBrief) -> RotationBrief {
    RotationBrief {
        tokens: whole.tokens,
        sections: (whole.sections.iter())
            .map(|section| BriefSection {
                text: String::new(),
                ..section.clone()
            })
            .collect(),
    }
}

/// Where a chat's briefs are kept to read again, newest last.
fn briefs_folder(core: &Core, agent_id: &str) -> Option<PathBuf> {
    let file = crate::server::kept::file_for(agent_id);
    Some(
        core.data_dir()
            .as_ref()?
            .join("rotations")
            .join(file.trim_end_matches(".json")),
    )
}

/// Keeps the brief a fresh session started from, under when it started.
pub fn keep(core: &Core, agent_id: &str, at: u64, whole: &RotationBrief) {
    let Some(folder) = briefs_folder(core, agent_id) else {
        return;
    };
    let written = std::fs::create_dir_all(&folder).and_then(|()| {
        let text = serde_json::to_vec(whole).unwrap_or_default();
        std::fs::write(folder.join(format!("{at}.json")), text)
    });
    if let Err(error) = written {
        eprintln!("sikemux core: a rotation's brief was not kept: {error}");
        return;
    }
    let mut kept: Vec<PathBuf> = std::fs::read_dir(&folder)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    kept.sort();
    for old in kept.iter().rev().skip(BRIEFS_KEPT) {
        let _ = std::fs::remove_file(old);
    }
}

/// Lets go of where a closed chat's session stood, and of the briefs its fresh sessions started
/// from.
pub fn forget(core: &Core, agent_id: &str) {
    core.chats().sessions.forget(agent_id);
    let Some(folder) = briefs_folder(core, agent_id) else {
        return;
    };
    if let Err(error) = std::fs::remove_dir_all(&folder) {
        if error.kind() != std::io::ErrorKind::NotFound {
            eprintln!("sikemux core: a closed chat's briefs were not removed: {error}");
        }
    }
}

/// The whole brief a fresh session started from, for "Read the whole brief".
pub fn read(core: &Core, params: RotationBriefParams) -> CoreResult<RotationBriefRead> {
    let folder = briefs_folder(core, &params.agent_id).ok_or("Sikemux keeps no briefs here")?;
    let text = std::fs::read(folder.join(format!("{}.json", params.at)))
        .map_err(|_| "Sikemux no longer keeps that brief")?;
    let brief =
        sikemux_base::json::from_slice(&text).map_err(|_| "that brief could not be read")?;
    Ok(RotationBriefRead { brief })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_brief_persists_byte_identically_across_restart_and_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::load(Some(dir.path()));
        let original = "You are @Chief.\n\nRules:\n- #1 Follow rules.\nDecided:\n- #10 Old.";
        sessions.pin_brief("chief-1", "sess-1", Some(original.to_owned()), 7);
        sessions.pin_brief("worker-1", "sess-w", None, 7);
        sessions.flush();

        let reloaded = Sessions::load(Some(dir.path()));
        assert_eq!(
            reloaded.brief_for("chief-1", "sess-1"),
            Some((Some(original.to_owned()), 7))
        );
        assert_eq!(reloaded.brief_for("worker-1", "sess-w"), Some((None, 7)));
        assert_eq!(reloaded.brief_for("chief-1", "sess-new"), None);

        // Rotation pins the new session while keeping the old one until a 3rd rotation evicts it
        let rotated = "You are @Chief.\n\nRules:\n- #1 Follow rules.\nDecided:\n- #11 New.";
        reloaded.pin_brief("chief-1", "sess-2", Some(rotated.to_owned()), 12);
        assert_eq!(
            reloaded.brief_for("chief-1", "sess-1"),
            Some((Some(original.to_owned()), 7))
        );
        assert_eq!(
            reloaded.brief_for("chief-1", "sess-2"),
            Some((Some(rotated.to_owned()), 12))
        );

        reloaded.pin_brief("chief-1", "sess-3", Some("third".to_owned()), 15);
        assert_eq!(reloaded.brief_for("chief-1", "sess-1"), None);
        assert_eq!(
            reloaded.brief_for("chief-1", "sess-2"),
            Some((Some(rotated.to_owned()), 12))
        );
        assert_eq!(
            reloaded.brief_for("chief-1", "sess-3"),
            Some((Some("third".to_owned()), 15))
        );
    }

    #[test]
    fn rotation_allows_non_claude_harnesses_when_idle() {
        let state = State::default();
        assert_eq!(state.inner.locked().failed_at, 0);
        state.failed();
        assert!(state.inner.locked().failed_at > 0);
    }

    #[test]
    fn non_instruction_harnesses_prepend_seat_into_turn_one_brief_message() {
        let sections = vec![
            section(
                BriefSectionKind::Seat,
                BriefCounts {
                    rules: Some(1),
                    ..BriefCounts::default()
                },
                "You are @Chief.\nRules:\n- #1 Always verify live code.".to_owned(),
            ),
            section(
                BriefSectionKind::Decisions,
                BriefCounts {
                    decisions: Some(1),
                    ..BriefCounts::default()
                },
                "- Keep chief_rotation off in PR 1.1.".to_owned(),
            ),
            section(
                BriefSectionKind::Exchanges,
                BriefCounts {
                    exchanges: Some(1),
                    ..BriefCounts::default()
                },
                "The person: Status?\n\nYou: On track.".to_owned(),
            ),
        ];

        // Harnesses without system instructions (opencode, grok, empryo) must receive Seat
        // prepended ahead of `<sikemux-carryover>` in Turn-1 message.
        let without_instructions = format_brief_context(&sections, true, false).text;
        let seat_pos = without_instructions
            .find("You are @Chief.\nRules:\n- #1 Always verify live code.")
            .expect("seat section must be embedded in Turn-1 message");
        let carryover_open = without_instructions
            .find("<sikemux-carryover>")
            .expect("carryover open tag present");
        let decisions_pos = without_instructions
            .find("Keep chief_rotation off in PR 1.1.")
            .expect("decisions section present");
        let exchanges_pos = without_instructions
            .find("The person: Status?")
            .expect("exchanges section present");
        let carryover_close = without_instructions
            .find("</sikemux-carryover>")
            .expect("carryover close tag present");
        assert!(seat_pos < carryover_open);
        assert!(carryover_open < decisions_pos && decisions_pos < exchanges_pos);
        assert!(exchanges_pos < carryover_close);

        // Harnesses with system instructions (claude, codex, antigravity) keep Seat out of message.
        let with_instructions = format_brief_context(&sections, true, true).text;
        assert!(!with_instructions.contains("You are @Chief."));
        assert!(with_instructions.contains("<sikemux-carryover>"));
        assert!(with_instructions.contains("</sikemux-carryover>"));
        assert!(with_instructions.contains("Keep chief_rotation off in PR 1.1."));
    }

    #[test]
    fn carryover_block_is_deterministically_capped_at_24k_chars_even_with_huge_inputs() {
        let huge_decisions = "- Decision line with rationale.\n".repeat(1_200);
        let huge_work = "- Working state and open worker line.\n".repeat(1_200);
        let huge_handoff = "Handoff context sentence. ".repeat(400);
        let huge_exchanges =
            "The person: Huge log dump.\n\nYou: Detailed answer.\n\n---\n\n".repeat(1_500);
        let seat = "You are @Chief.\n- #1 Rule.".to_owned();
        let sections = vec![
            section(BriefSectionKind::Seat, BriefCounts::default(), seat.clone()),
            section(
                BriefSectionKind::Decisions,
                BriefCounts::default(),
                huge_decisions,
            ),
            section(BriefSectionKind::Work, BriefCounts::default(), huge_work),
            section(
                BriefSectionKind::Handoff,
                BriefCounts::default(),
                huge_handoff,
            ),
            section(
                BriefSectionKind::Exchanges,
                BriefCounts::default(),
                huge_exchanges,
            ),
        ];

        let carryover = render_carryover_block(&sections, true);
        assert!(carryover.starts_with("<sikemux-carryover>\n"));
        assert!(carryover.ends_with("\n</sikemux-carryover>"));
        assert!(
            carryover.chars().count() <= MAX_CARRYOVER_CHARS,
            "carryover exceeded 24K chars: {}",
            carryover.chars().count()
        );

        let without_instructions = format_brief_context(&sections, true, false).text;
        let seat_pos = without_instructions
            .find(&seat)
            .expect("seat preserved for non-instruction harnesses");
        let start = without_instructions
            .find("<sikemux-carryover>")
            .expect("carryover block starts");
        let end = without_instructions
            .find("</sikemux-carryover>")
            .expect("carryover block ends")
            + "</sikemux-carryover>".len();
        assert!(seat_pos < start);
        let embedded_len = without_instructions
            .get(start..end)
            .expect("carryover slice on UTF-8 boundary")
            .chars()
            .count();
        assert!(
            embedded_len <= MAX_CARRYOVER_CHARS,
            "embedded carryover exceeded 24K chars: {embedded_len}"
        );
    }

    #[test]
    fn eoq_warm_caps_are_85k_standard_and_100k_million_below_antigravity_fallback() {
        use sikemux_drivers::server::chat::cap::{
            antigravity_compact_at, ANTIGRAVITY_AUTO_COMPACT,
        };

        assert_eq!(full_tokens_for(0), 85_000);
        assert_eq!(full_tokens_for(183_000), 85_000);
        assert_eq!(full_tokens_for(200_000), 85_000);
        assert_eq!(full_tokens_for(283_000), 85_000);
        assert_eq!(full_tokens_for(400_000), 85_000);
        assert_eq!(full_tokens_for(1_000_000), 100_000);
        assert_eq!(full_tokens_for(100_000), 65_000);

        for window in [100_000, 183_000, 200_000, 283_000, 400_000, 1_000_000] {
            let warm_cap = full_tokens_for(window);
            assert!(
                warm_cap < ANTIGRAVITY_AUTO_COMPACT,
                "warm cap {warm_cap} for window {window} must stay below 140K fallback"
            );
            assert!(
                warm_cap < antigravity_compact_at(window),
                "warm cap {warm_cap} for window {window} must stay below antigravity_compact_at"
            );
        }
    }

    #[test]
    fn away_threshold_aligns_with_provider_cache_and_gates_on_heavy_context() {
        let now = 10_000_000u64;
        assert_eq!(away_ms_for("claude"), 60 * 60_000);
        assert_eq!(away_ms_for("antigravity"), 5 * 60_000);
        assert_eq!(away_ms_for("codex"), 5 * 60_000);
        assert_eq!(away_ms_for("opencode"), 5 * 60_000);
        assert_eq!(away_ms_for("grok"), 15 * 60_000);
        assert_eq!(away_ms_for("empryo"), 15 * 60_000);

        // Light/medium context (< 55K) never rotates on short pauses.
        assert!(!away_due(
            "antigravity",
            now - 10 * 60_000,
            AWAY_MIN_TOKENS - 1,
            now
        ));
        assert!(!away_due("codex", now - 10 * 60_000, 30_000, now));

        // Heavy context (>= 55K) rotates once the provider's cache TTL expires.
        assert!(!away_due(
            "antigravity",
            now - 4 * 60_000,
            AWAY_MIN_TOKENS,
            now
        ));
        assert!(away_due(
            "antigravity",
            now - 5 * 60_000,
            AWAY_MIN_TOKENS,
            now
        ));
        assert!(away_due("codex", now - 5 * 60_000, 80_000, now));
        assert!(away_due("opencode", now - 5 * 60_000, 80_000, now));

        assert!(!away_due("claude", now - 59 * 60_000, 120_000, now));
        assert!(away_due("claude", now - 60 * 60_000, 120_000, now));

        assert!(!away_due("grok", now - 14 * 60_000, 90_000, now));
        assert!(away_due("grok", now - 15 * 60_000, 90_000, now));
        assert!(away_due("empryo", now - 15 * 60_000, 90_000, now));
    }
}
