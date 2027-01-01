//! Keeps every chat's vendor session small. Claude compacts it near 150K tokens, told by the
//! core what to keep and handed the core's facts after. The core compacts any big session
//! itself when it sits idle long enough that the prompt cache is about to die, so coming back
//! to it later does not read it all again uncached. The chat the person sees is the core's
//! record, so none of this changes it.

use crate::server::chat_state::ChatParts;
pub use sikemux_calls::chat::KeepHistoryParams;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_wire::protocol::AgentState;

use sikemux_view::turn::{TurnPhase, TurnState, TurnWait, TurnWaitKind};

use super::{Chat, ChatCommand};
use crate::server::{Core, CoreResult};
use sikemux_view::chat::ExpiredCache;

/// Claude cuts what a compaction hook answers past this many characters.
const HOOK_CHARS: usize = 10_000;
/// One message of the person's past this is cut, so a pasted log leaves room for the rest.
const LONGEST_SAID: usize = 1_500;
/// One line of what is open past this is cut, so a long command a worker waits on leaves the
/// person's words their room.
pub const LONGEST_OPEN: usize = 300;
/// Share of the compaction keep-list reserved for open work (30%) and active rules (30%).
const OPEN_SHARE_PCT: usize = 30;
const RULES_SHARE_PCT: usize = 30;
/// A compaction Claude never answered stops holding the chat awake after this.
const COMPACTING_MS: u64 = 10 * 60_000;
/// Claude Code keeps the prompt cache an hour; idle this long, a compaction still reads it warm.
const IDLE_COMPACT_MS: u64 = 50 * 60_000;
const SLEEP_COMPACT_MS: u64 = 40 * 60_000;
const CACHE_MS: u64 = 60 * 60_000;
/// Gemini implicit prompt cache expires near 5 minutes; compact at 4 minutes while still warm.
const ANTIGRAVITY_IDLE_COMPACT_MS: u64 = 4 * 60_000;
const ANTIGRAVITY_SLEEP_COMPACT_MS: u64 = 3 * 60_000;
const ANTIGRAVITY_CACHE_MS: u64 = 5 * 60_000;
/// Short-TTL prompt-cached providers (Codex, OpenCode, OMP, Pi): ~5 minute cache window.
const SHORT_CACHE_MS: u64 = 5 * 60_000;
const SHORT_IDLE_COMPACT_MS: u64 = 4 * 60_000;
const SHORT_SLEEP_COMPACT_MS: u64 = 3 * 60_000;
/// Local KV-cache runtimes (oMLX / local): longer warm window before eviction.
const LOCAL_CACHE_MS: u64 = 15 * 60_000;
const LOCAL_IDLE_COMPACT_MS: u64 = 12 * 60_000;
const LOCAL_SLEEP_COMPACT_MS: u64 = 10 * 60_000;

/// Providers whose calls the core does not see drop an idle cache as early as this.
const UNSEEN_CACHE_MS: u64 = 5 * 60_000;

fn debug_cache_ms() -> Option<u64> {
    static OVERRIDE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        cfg!(debug_assertions)
            .then(|| std::env::var("SIKEMUX_CACHE_MS").ok()?.parse().ok())
            .flatten()
    })
}

/// How long the prompt cache lives: an hour, or in a debug build whatever `SIKEMUX_CACHE_MS`
/// says, so a throwaway core can watch a cache expire in a minute.
fn cache_ms() -> u64 {
    debug_cache_ms().unwrap_or(CACHE_MS)
}

pub(crate) fn cache_ms_for(provider: &str) -> Option<u64> {
    match provider.to_ascii_lowercase().as_str() {
        "claude" => Some(cache_ms()),
        "antigravity" => Some(debug_cache_ms().unwrap_or(ANTIGRAVITY_CACHE_MS)),
        "codex" | "opencode" | "omp" | "pi" => Some(debug_cache_ms().unwrap_or(SHORT_CACHE_MS)),
        "omlx" | "local" => Some(debug_cache_ms().unwrap_or(LOCAL_CACHE_MS)),
        _ => None,
    }
}

pub(crate) fn idle_compact_ms_for(provider: &str) -> Option<u64> {
    match provider.to_ascii_lowercase().as_str() {
        "claude" => Some(IDLE_COMPACT_MS),
        "antigravity" => Some(ANTIGRAVITY_IDLE_COMPACT_MS),
        "codex" | "opencode" | "omp" | "pi" => Some(SHORT_IDLE_COMPACT_MS),
        "omlx" | "local" => Some(LOCAL_IDLE_COMPACT_MS),
        _ => None,
    }
}

pub(crate) fn sleep_compact_ms_for(provider: &str) -> Option<u64> {
    match provider.to_ascii_lowercase().as_str() {
        "claude" => Some(SLEEP_COMPACT_MS),
        "antigravity" => Some(ANTIGRAVITY_SLEEP_COMPACT_MS),
        "codex" | "opencode" | "omp" | "pi" => Some(SHORT_SLEEP_COMPACT_MS),
        "omlx" | "local" => Some(LOCAL_SLEEP_COMPACT_MS),
        _ => None,
    }
}

/// Whether `provider` can write a quiet between-turns handoff note (Claude only, when its tool
/// hook is installed on the running session).
pub(crate) fn provider_supports_handoff(provider: &str) -> bool {
    provider.eq_ignore_ascii_case("claude")
}

/// Whether `provider` supports quiet between-turns compaction.
pub(crate) fn provider_supports_compact(provider: &str) -> bool {
    matches!(
        provider.to_ascii_lowercase().as_str(),
        "claude" | "antigravity" | "opencode"
    )
}

/// Which idle command (if any) the core should send before a chat's prompt cache expires.
pub(crate) fn idle_command_for(
    provider: &str,
    persistent: bool,
    rotation_on: bool,
) -> Option<ChatCommand> {
    if persistent && rotation_on && provider_supports_handoff(provider) {
        Some(ChatCommand::TakeHandoff)
    } else if provider_supports_compact(provider) {
        Some(ChatCommand::Compact)
    } else {
        None
    }
}
/// Window-relative token threshold above which an idle chat is worth compacting before its
/// prompt cache dies.
fn idle_compact_tokens(
    provider: &str,
    model: Option<&str>,
    reported_window: Option<u64>,
    chief: bool,
) -> u64 {
    let window =
        sikemux_drivers::server::chat::cap::effective_window_with(provider, model, reported_window);
    if provider == "antigravity" {
        sikemux_drivers::server::chat::cap::window_pct(window, 50, 80_000, 120_000)
    } else if chief {
        sikemux_drivers::server::chat::cap::window_pct(window, 55, 100_000, 150_000)
    } else {
        sikemux_drivers::server::chat::cap::window_pct(window, 80, 140_000, 200_000)
    }
}
/// When the chat's session last called the model and how much context that call carried.
#[derive(Default)]
pub struct Meter {
    last_call_ms: AtomicU64,
    context: AtomicU64,
    first_context: AtomicU64,
    window: AtomicU64,
    /// The session was compacted since its last call, so its idle stretch needs no other.
    compacted: AtomicBool,
    /// When the session last lost what it was told: it was compacted or started fresh.
    forgot_at: AtomicU64,
    /// A compaction happened and the next turn has not yet received the post-compaction brief.
    needs_after_compaction: AtomicBool,
    /// When the core asked for the compaction still running, or 0.
    compacting_since: AtomicU64,
    /// Wakes callers waiting for an in-flight compaction to finish or stop.
    compaction_done: tokio::sync::Notify,
    /// The person chose to keep the full history for the next message after the cache expired.
    keeps_history: AtomicBool,
    /// The person stopped the turn while the chat was summarised ahead of its message.
    summarise_stopped: AtomicBool,
    /// When the last turn finished, or 0 once its suggestion was asked for or cannot be.
    unsuggested_since: AtomicU64,
}

/// What a meter keeps while its chat sleeps or its core starts again.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptMeter {
    last_call_ms: u64,
    context: u64,
    #[serde(default)]
    first_context: u64,
    #[serde(default)]
    window: u64,
    compacted: bool,
    #[serde(default)]
    keeps_history: bool,
    #[serde(default)]
    forgot_at: u64,
    #[serde(default)]
    needs_after_compaction: bool,
}

impl KeptMeter {
    pub fn keep_history(&mut self, keep: bool) {
        self.keeps_history = keep;
    }
}

impl Meter {
    pub fn kept(&self) -> KeptMeter {
        KeptMeter {
            last_call_ms: self.last_call_ms.load(Ordering::Acquire),
            context: self.context.load(Ordering::Acquire),
            first_context: self.first_context.load(Ordering::Acquire),
            window: self.window.load(Ordering::Acquire),
            compacted: self.compacted.load(Ordering::Acquire),
            keeps_history: self.keeps_history.load(Ordering::Acquire),
            forgot_at: self.forgot_at.load(Ordering::Acquire),
            needs_after_compaction: self.needs_after_compaction.load(Ordering::Acquire),
        }
    }

    pub fn take_up(&self, kept: KeptMeter) {
        self.last_call_ms
            .store(kept.last_call_ms, Ordering::Release);
        self.context.store(kept.context, Ordering::Release);
        self.first_context
            .store(kept.first_context, Ordering::Release);
        self.window.store(kept.window, Ordering::Release);
        self.compacted.store(kept.compacted, Ordering::Release);
        self.keeps_history
            .store(kept.keeps_history, Ordering::Release);
        self.forgot_at.store(kept.forgot_at, Ordering::Release);
        self.needs_after_compaction
            .store(kept.needs_after_compaction, Ordering::Release);
    }

    pub fn called(&self, context: u64) {
        self.last_call_ms.store(epoch_ms(), Ordering::Release);
        self.context.store(context, Ordering::Release);
        if context > 0 {
            let _ = self.first_context.compare_exchange(
                0,
                context,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        self.compacted.store(false, Ordering::Release);
        self.keeps_history.store(false, Ordering::Release);
    }

    pub fn compacted(&self, context: u64) {
        self.context.store(context, Ordering::Release);
        self.compacted.store(true, Ordering::Release);
        self.needs_after_compaction.store(true, Ordering::Release);
        self.suggests_nothing();
        self.forgot_at.store(epoch_ms(), Ordering::Release);
    }

    pub fn take_after_compaction(&self) -> bool {
        self.needs_after_compaction.swap(false, Ordering::AcqRel)
    }

    pub fn mark_after_compaction_delivered(&self) {
        self.needs_after_compaction.store(false, Ordering::Release);
    }

    pub fn forgot_at(&self) -> u64 {
        self.forgot_at.load(Ordering::Acquire)
    }

    /// The core's own compaction runs, so the agent is at work though no turn shows.
    pub fn compacting(&self) -> bool {
        let since = self.compacting_since.load(Ordering::Acquire);
        since > 0 && epoch_ms().saturating_sub(since) < COMPACTING_MS
    }

    pub fn context(&self) -> u64 {
        self.context.load(Ordering::Acquire)
    }

    pub fn note_window(&self, window: u64) {
        if window > 0 {
            self.window.store(window, Ordering::Release);
        }
    }

    pub fn window(&self) -> Option<u64> {
        let window = self.window.load(Ordering::Acquire);
        (window > 0).then_some(window)
    }

    pub fn first_context(&self) -> u64 {
        self.first_context.load(Ordering::Acquire)
    }

    pub fn last_call_ms(&self) -> u64 {
        self.last_call_ms.load(Ordering::Acquire)
    }

    pub fn is_compacted(&self) -> bool {
        self.compacted.load(Ordering::Acquire)
    }

    /// A fresh session starts with nothing in it, and no call yet.
    pub fn started_fresh(&self) {
        self.last_call_ms.store(0, Ordering::Release);
        self.context.store(0, Ordering::Release);
        self.first_context.store(0, Ordering::Release);
        self.window.store(0, Ordering::Release);
        self.compacted.store(false, Ordering::Release);
        self.needs_after_compaction.store(false, Ordering::Release);
        self.suggests_nothing();
        self.forgot_at.store(epoch_ms(), Ordering::Release);
    }

    pub fn compaction_over(&self) {
        self.compacting_since.store(0, Ordering::Release);
        self.compaction_done.notify_waiters();
    }

    /// A core-initiated compaction or handoff note was skipped or failed before compacting the
    /// session, so clear both `compacted` and the wake lock.
    pub fn compaction_failed(&self) {
        self.compacted.store(false, Ordering::Release);
        self.compaction_over();
    }

    pub fn compaction_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.compaction_done.notified()
    }

    pub fn turn_ended(&self, finished: bool) {
        let since = if finished { epoch_ms() } else { 0 };
        self.unsuggested_since.store(since, Ordering::Release);
    }

    pub fn suggests_nothing(&self) {
        self.unsuggested_since.store(0, Ordering::Release);
    }

    /// Takes the one suggestion a finished turn may be asked for. On a cold cache the ask would
    /// write the whole context again, so there is none.
    pub fn take_suggestion(&self, calls_seen: bool) -> bool {
        let finished = self.unsuggested_since.swap(0, Ordering::AcqRel);
        let (used, life) = if calls_seen {
            (self.last_call_ms(), cache_ms())
        } else {
            (finished, UNSEEN_CACHE_MS)
        };
        let cleared = calls_seen && self.compacted.load(Ordering::Acquire);
        finished > 0 && !cleared && epoch_ms().saturating_sub(used) < life
    }

    /// The session has sat idle since a call whose cache is still warm, big enough that a
    /// compaction pays, and none has run since.
    fn worth_compacting(&self, now: u64, big_from: u64, cache_life: u64) -> Option<u64> {
        let last = self.last_call_ms.load(Ordering::Acquire);
        let idle = now.saturating_sub(last);
        let warm = last > 0 && idle < cache_life;
        let big = self.context.load(Ordering::Acquire) >= big_from;
        (warm && big && !self.compacted.load(Ordering::Acquire)).then_some(idle)
    }
}

/// Clips `text` to at most `max_chars` without ever slicing mid-word.
/// Prefers complete line boundaries and appends an explicit clipped-item count.
pub(crate) fn clip_lines(text: &str, max_chars: usize, clipped_hint: &str) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let mut kept = String::new();
    let mut kept_lines = 0usize;
    let mut used = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let remaining = total.saturating_sub(idx + 1);
        let footer_reserve = if remaining > 0 {
            format!("\n- and {remaining} more lines clipped; {clipped_hint}")
                .chars()
                .count()
        } else {
            0
        };
        let sep = usize::from(kept_lines > 0);
        let line_len = line.chars().count();
        if used + sep + line_len + footer_reserve <= max_chars {
            if kept_lines > 0 {
                kept.push('\n');
                used += 1;
            }
            kept.push_str(line);
            used += line_len;
            kept_lines += 1;
        } else {
            break;
        }
    }
    if kept_lines == 0 {
        let remaining = total.saturating_sub(1);
        let footer = if remaining > 0 {
            format!("\n- and {remaining} more lines clipped; {clipped_hint}")
        } else {
            format!(" ({clipped_hint})")
        };
        let budget = max_chars.saturating_sub(footer.chars().count() + 1);
        let first = lines.first().copied().unwrap_or("");
        let clipped_first = clip_words(first, budget);
        return format!("{clipped_first}…{footer}");
    }
    let clipped = total.saturating_sub(kept_lines);
    if clipped > 0 {
        let noun = if clipped == 1 { "line" } else { "lines" };
        kept.push_str(&format!(
            "\n- and {clipped} more {noun} clipped; {clipped_hint}"
        ));
    }
    kept
}

fn clip_words(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut cut_byte = 0usize;
    let mut last_space = None;
    for (count, (byte_idx, ch)) in text.char_indices().enumerate() {
        if count >= max_chars {
            break;
        }
        cut_byte = byte_idx + ch.len_utf8();
        if ch.is_whitespace() {
            last_space = Some(byte_idx);
        }
    }
    let end = last_space.filter(|&i| i > 0).unwrap_or(cut_byte);
    text.get(..end).unwrap_or(text).trim_end().to_owned()
}

fn keep_list_budget(provider: &str) -> usize {
    if provider == "antigravity" {
        sikemux_drivers::server::chat::cap::ANTIGRAVITY_COMPACT_FOCUS_CHARS
    } else {
        HOOK_CHARS
    }
}

fn format_keep_list(
    max_chars: usize,
    rules: Option<&str>,
    continuity: Option<&str>,
    open: &[String],
    persons_words: impl FnOnce(usize) -> Vec<String>,
) -> String {
    let mut text = "Sikemux keeps the record of this chat. In the summary, keep under their own \
                    heading, word for word: active project/routing rules, every message of the \
                    person's below, every call still open to the person, and what you and your \
                    workers are waiting on, with what each waits for. A message ending in [cut] \
                    was longer: only its start is here, so keep that start and say it was cut."
        .to_owned();
    let rules_share = max_chars * RULES_SHARE_PCT / 100;
    let open_share = max_chars * OPEN_SHARE_PCT / 100;
    if let Some(rules) = rules {
        let kept = clip_lines(rules, rules_share, "use memory_list for the rest");
        text.push_str("\n\n");
        text.push_str(&kept);
    }
    if let Some(continuity) = continuity {
        text.push_str("\n\n");
        let rest_hint = format!(
            "use {}, {}, or {} for the rest",
            sikemux_base::cli::tool_hints::WORKER_LIST,
            sikemux_base::cli::tool_hints::WORK_READ,
            sikemux_base::cli::tool_hints::PAGE_LIST,
        );
        text.push_str(&clip_lines(continuity, open_share / 2, &rest_hint));
    }
    if !open.is_empty() {
        text.push_str("\n\nStill open, as Sikemux has it now:");
        let mut room = if continuity.is_some() {
            open_share / 2
        } else {
            open_share
        };
        for (shown, line) in open.iter().enumerate() {
            let Some(left) = room.checked_sub(line.chars().count() + 1) else {
                text.push_str(&format!("\n- and {} more", open.len() - shown));
                break;
            };
            room = left;
            text.push('\n');
            text.push_str(line);
        }
    }
    const SAID: &str = "\n\nThe person's messages, oldest first:";
    let budget = max_chars.saturating_sub(text.chars().count() + SAID.len());
    let said = persons_words(budget);
    if !said.is_empty() {
        text.push_str(SAID);
        for said in said {
            text.push_str("\n- ");
            text.push_str(&said);
        }
    }
    text
}

/// What a compaction must keep: active rules, what is still open, and the person's own words as
/// the core's record holds them.
pub fn keep_list(core: &Core, chat: &Chat) -> String {
    let rules = (core.chat_above().memory_after_compaction)(core, chat.agent_id());
    let continuity = chat
        .chief()
        .then(|| (core.chat_above().chief_compaction_continuity)(core, chat.agent_id()))
        .flatten();
    let open = (core.chat_above().open_work)(core, chat.agent_id());
    format_keep_list(
        keep_list_budget(chat.provider()),
        rules.as_deref(),
        continuity.as_deref(),
        &open,
        |budget| chat.feed.persons_words(budget, LONGEST_SAID),
    )
}

/// What a session is handed back after its compaction: active project/goal rules and notes,
/// and what is open now. When `always_include_rules` is false (Claude's native hook where the
/// system prompt already holds the pinned brief), rules are included only when no brief is pinned.
pub fn after_compaction_text(
    core: &Core,
    chat: &Chat,
    always_include_rules: bool,
) -> Option<String> {
    let agent_id = chat.agent_id();
    let brief = (always_include_rules || chat.brief().is_none())
        .then(|| (core.chat_above().memory_after_compaction)(core, agent_id))
        .flatten();
    let continuity = chat
        .chief()
        .then(|| (core.chat_above().chief_compaction_continuity)(core, agent_id))
        .flatten();
    let open = if chat.chief() || always_include_rules {
        (core.chat_above().open_work)(core, agent_id)
    } else {
        Vec::new()
    };
    let facts = (!open.is_empty()).then(|| {
        format!(
            "Sikemux's facts as the session goes on after its compaction:\n{}",
            open.join("\n")
        )
    });
    assemble_after_compaction(brief, continuity, facts, HOOK_CHARS)
}

pub(crate) fn assemble_after_compaction(
    brief: Option<String>,
    continuity: Option<String>,
    facts: Option<String>,
    max_chars: usize,
) -> Option<String> {
    let tail_parts: Vec<String> = [continuity, facts].into_iter().flatten().collect();
    let tail = (!tail_parts.is_empty()).then(|| tail_parts.join("\n\n"));
    let rest_hint = format!(
        "use {}, {}, or {} for the rest",
        sikemux_base::cli::tool_hints::WORKER_LIST,
        sikemux_base::cli::tool_hints::WORK_READ,
        sikemux_base::cli::tool_hints::PAGE_LIST,
    );
    match (brief, tail) {
        (None, None) => None,
        (Some(brief), None) => Some(clip_lines(
            &brief,
            max_chars,
            "use memory_list for the rest",
        )),
        (None, Some(tail)) => Some(clip_lines(&tail, max_chars, &rest_hint)),
        (Some(brief), Some(tail)) => {
            // Reserve room for continuity and open-work facts so a long rules brief never
            // clips them past the compaction hook budget.
            let tail_kept = clip_lines(&tail, max_chars / 2, &rest_hint);
            let brief_budget = max_chars.saturating_sub(tail_kept.chars().count() + 2);
            let brief_kept = clip_lines(&brief, brief_budget, "use memory_list for the rest");
            Some(format!("{brief_kept}\n\n{tail_kept}"))
        }
    }
}

/// What a Claude session's native `SessionStart:compact` hook hands back after compaction.
pub fn after_compaction(core: &Core, chat: &Chat) -> Option<String> {
    after_compaction_text(core, chat, true)
}

/// Universal post-compaction memory and open-work context injected on the first turn after
/// compaction for any harness.
pub fn after_compaction_context(
    core: &Core,
    chat: &Chat,
) -> Option<sikemux_wire::protocol::ChatContext> {
    let text = after_compaction_text(core, chat, true)?;
    Some(crate::sessions::for_agent::sikemux_context(
        "after-compaction",
        "Project rules and work after compaction",
        &text,
    ))
}

pub fn standing(turn: &TurnState, now: u64) -> String {
    match turn.state {
        TurnPhase::Working => match &turn.on {
            Some(on) => format!("Working on {on}"),
            None => "Working".to_owned(),
        },
        TurnPhase::Waiting => match &turn.wait {
            Some(wait) => format!("Waiting on {}", waited(wait, now)),
            None => "Waiting".to_owned(),
        },
        TurnPhase::NeedsYou => match &turn.call {
            Some(call) => format!("Needs the person: {}", call.question),
            None => "Needs the person".to_owned(),
        },
        TurnPhase::Done => "Done".to_owned(),
        TurnPhase::Stopped => match turn
            .stopped
            .as_ref()
            .and_then(|stopped| stopped.left.as_deref())
        {
            Some(left) => format!("Stopped with this left: {left}"),
            None => "Stopped".to_owned(),
        },
        TurnPhase::Failed => "Failed".to_owned(),
        TurnPhase::Unknown => "Unknown".to_owned(),
    }
}

pub fn waited(wait: &TurnWait, now: u64) -> String {
    if wait.kind == TurnWaitKind::Land {
        return format!(
            "its land onto {}, since {}",
            wait.what,
            ago(now, wait.started_at)
        );
    }
    let kind = match wait.kind {
        TurnWaitKind::Ci => "CI",
        TurnWaitKind::Deploy => "a deploy",
        TurnWaitKind::Agent => "an agent",
        TurnWaitKind::Timer => "a timer",
        TurnWaitKind::Process => "a process",
        TurnWaitKind::Check => "a check",
        TurnWaitKind::Watch => "a repeating check",
        TurnWaitKind::Line => "its turn on the host",
        TurnWaitKind::InUse => "something in use",
        TurnWaitKind::Land => "a land",
        TurnWaitKind::Unknown => "something",
    };
    format!("{kind}, {}, since {}", wait.what, ago(now, wait.started_at))
}

pub fn ago(now: u64, at: u64) -> String {
    let minutes = now.saturating_sub(at) / 60_000;
    match minutes {
        0 => "a moment ago".to_owned(),
        1..=89 => format!("{minutes} min ago"),
        _ => format!("{} h ago", minutes / 60),
    }
}

fn big_from(chat: &Chat) -> u64 {
    let model = chat.current_launch().model;
    idle_compact_tokens(
        chat.provider(),
        model.as_deref(),
        chat.meter.window(),
        chat.is_persistent(),
    )
}

fn expired_big_from(provider: &str, model: Option<&str>, reported_window: Option<u64>) -> u64 {
    idle_compact_tokens(provider, model, reported_window, false)
}

/// A big chat whose prompt cache has expired since its last call, uncompacted: its next
/// message reads its whole history again unless the chat is summarised first, which it is
/// unless the person keeps the full history.
fn expired_cache(chat: &Chat, now: u64) -> Option<ExpiredCache> {
    if chat.meter.compacting() {
        return None;
    }
    let model = chat.current_launch().model;
    expired_from(chat.provider(), model.as_deref(), chat.meter.kept(), now)
}

fn expired_from(
    provider: &str,
    model: Option<&str>,
    meter: KeptMeter,
    now: u64,
) -> Option<ExpiredCache> {
    let life = cache_ms_for(provider)?;
    let expired = meter.last_call_ms > 0
        && now.saturating_sub(meter.last_call_ms) >= life
        && meter.context
            >= expired_big_from(provider, model, (meter.window > 0).then_some(meter.window))
        && !meter.compacted;
    expired.then_some(ExpiredCache {
        tokens: meter.context,
        at: meter.last_call_ms + life,
        summarise: provider_supports_compact(provider) && !meter.keeps_history,
    })
}

/// Tells each chat's clients whether its cache has expired, sleeping chats' too.
pub fn tell_expired(core: &Core, now: u64) {
    for agent_id in core.chats().ids() {
        if let Some(chat) = core.chats().get(&agent_id) {
            chat.feed.set_expired_cache(expired_cache(&chat, now));
        }
    }
    for (feed, meter, provider) in core.chats().resting_meters() {
        feed.set_expired_cache(expired_from(&provider, None, meter, now));
    }
}

/// Whether the message about to go summarises the chat first.
pub fn summarises_first(chat: &Chat) -> bool {
    expired_cache(chat, epoch_ms()).is_some_and(|expired| expired.summarise)
}

/// The person stopped the turn: a summary its message waits on lets the message go no further.
pub fn stop_summarising(chat: &Chat) {
    if chat.meter.compacting() {
        chat.meter.summarise_stopped.store(true, Ordering::Release);
        chat.meter.compaction_done.notify_waiters();
    }
}

/// Whether the person stopped the turn since its summary began.
pub fn summarise_stopped(chat: &Chat) -> bool {
    chat.meter.summarise_stopped.load(Ordering::Acquire)
}

/// Clears a previous stop before waiting for an in-flight compaction ahead of a new message.
pub fn clear_summarise_stopped(chat: &Chat) {
    chat.meter.summarise_stopped.store(false, Ordering::Release);
}

/// The core is summarising the chat ahead of its next message.
pub fn summarising(chat: &Chat) {
    chat.meter.summarise_stopped.store(false, Ordering::Release);
    chat.meter.compacted.store(true, Ordering::Release);
    chat.meter
        .compacting_since
        .store(epoch_ms(), Ordering::Release);
    chat.feed.set_expired_cache(None);
}

/// The person's switch for a chat whose cache expired: summarise it before the next message, or
/// keep its full history.
pub fn keep_history(core: &Core, params: KeepHistoryParams) -> CoreResult<()> {
    if let Some(chat) = core.chats().get(&params.agent_id) {
        chat.meter
            .keeps_history
            .store(params.keep, Ordering::Release);
        chat.feed
            .set_expired_cache(expired_cache(&chat, epoch_ms()));
        return Ok(());
    }
    let (feed, meter, provider) = core
        .chats()
        .resting_keeps_history(&params.agent_id, params.keep)
        .ok_or("no such chat")?;
    feed.set_expired_cache(expired_from(&provider, None, meter, epoch_ms()));
    Ok(())
}

fn waiting_on_process(core: &Core, chat: &Chat) -> bool {
    chat.feed.running_tasks() > 0
        || chat.feed.running_subagents() > 0
        || (core.chat_above().turn_state_now)(core, chat.agent_id()).is_some_and(|turn| {
            turn.state == TurnPhase::Working
                || turn
                    .wait
                    .as_ref()
                    .is_some_and(|wait| wait.kind == TurnWaitKind::Process)
        })
}

/// Compacts an idle Antigravity chat whose context crossed its window cap right after its turn
/// finishes, while its prompt cache is still hot. Suppressed when session rotation handles the
/// seat so `RotationReason::Full` cleanly preempts vendor `/compact`.
pub fn compact_over_cap(core: &Core, chat: &Chat, now: u64) -> bool {
    if super::rotation::may(core, chat) || chat.rotation.has_full_session() {
        return false;
    }
    compact_over_cap_when(chat, waiting_on_process(core, chat), now)
}

fn compact_over_cap_when(chat: &Chat, waiting: bool, now: u64) -> bool {
    let window = sikemux_drivers::server::chat::cap::effective_window_with(
        chat.provider(),
        chat.current_launch().model.as_deref(),
        chat.meter.window(),
    );
    let cap = sikemux_drivers::server::chat::cap::antigravity_compact_at(window);
    let due = chat.provider() == "antigravity"
        && chat.is_ready()
        && !chat.working()
        && chat.state_now() == AgentState::Idle
        && !chat.feed.has_queued()
        && !chat.meter.compacting()
        && !chat.meter.is_compacted()
        && chat.meter.context() >= cap
        && !waiting;
    if due {
        chat.meter.summarise_stopped.store(false, Ordering::Release);
        chat.meter.compacted.store(true, Ordering::Release);
        chat.meter.compacting_since.store(now, Ordering::Release);
    }
    due
}

/// Asks each big chat that has sat idle long enough to compact before its cache dies.
pub fn compact_idle(core: &Core, now: u64) {
    let rotation_on = super::rotation::on(core);
    for agent_id in core.chats().ids() {
        let Some(chat) = core.chats().get(&agent_id) else {
            continue;
        };
        if idle_command_for(chat.provider(), chat.is_persistent(), rotation_on).is_none() {
            continue;
        }
        let (Some(cache_life), Some(idle_after)) = (
            cache_ms_for(chat.provider()),
            idle_compact_ms_for(chat.provider()),
        ) else {
            continue;
        };
        let due = chat.is_ready()
            && !chat.working()
            && chat.state_now() == AgentState::Idle
            && !chat.feed.has_queued()
            && !chat.meter.compacting()
            && !waiting_on_process(core, &chat)
            && chat
                .meter
                .worth_compacting(now, big_from(&chat), cache_life)
                .is_some_and(|idle| idle >= idle_after);
        if due {
            compact(core, &chat, now);
        }
    }
}

/// Compacts a big chat about to sleep only once it has already sat idle long enough that its
/// cache is nearing expiry, so brief tab switches never trigger compaction.
pub fn compact_before_sleep(core: &Core, agent_id: &str, now: u64) -> bool {
    let Some(chat) = core.chats().get(agent_id) else {
        return false;
    };
    if !provider_supports_compact(chat.provider()) {
        return false;
    }
    let (Some(cache_life), Some(min_idle)) = (
        cache_ms_for(chat.provider()),
        sleep_compact_ms_for(chat.provider()),
    ) else {
        return false;
    };
    let due = !chat.is_persistent()
        && !chat.working()
        && chat.state_now() == AgentState::Idle
        && !chat.feed.has_queued()
        && !chat.meter.compacting()
        && !waiting_on_process(core, &chat)
        && (chat.meter)
            .worth_compacting(now, big_from(&chat), cache_life)
            .is_some_and(|idle| idle >= min_idle);
    if due {
        compact(core, &chat, now);
    }
    due
}

fn compact(core: &Core, chat: &Chat, now: u64) {
    let Some(command) = idle_command_for(
        chat.provider(),
        chat.is_persistent(),
        super::rotation::on(core),
    ) else {
        return;
    };
    chat.meter.summarise_stopped.store(false, Ordering::Release);
    chat.meter.compacted.store(true, Ordering::Release);
    chat.meter.compacting_since.store(now, Ordering::Release);
    if chat.send(command).is_err() {
        chat.meter.compaction_failed();
    }
}

/// A chat stays awake while it compacts, and a persistent seat until its idle stretch has been
/// compacted or handed off, since a sleeping agent cannot run either.
pub fn holds_awake(core: &Core, agent_id: &str, now: u64) -> bool {
    let rotation_on = super::rotation::on(core);
    core.chats().get(agent_id).is_some_and(|chat| {
        chat.meter.compacting()
            || (chat.is_persistent()
                && idle_command_for(chat.provider(), true, rotation_on).is_some()
                && cache_ms_for(chat.provider()).is_some_and(|life| {
                    chat.meter
                        .worth_compacting(now, big_from(&chat), life)
                        .is_some()
                }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_compact_skips_brief_tab_switches_and_fires_near_cache_expiry() {
        let meter = Meter::default();
        meter.take_up(KeptMeter {
            last_call_ms: 1_000_000,
            context: 180_000,
            first_context: 0,
            window: 0,
            compacted: false,
            keeps_history: false,
            forgot_at: 0,
            needs_after_compaction: false,
        });
        let claude_life = cache_ms_for("claude").unwrap();
        let claude_min = sleep_compact_ms_for("claude").unwrap();
        let claude_threshold = idle_compact_tokens("claude", None, None, false);
        // 30s and 2m idle must not compact before sleep
        assert!(meter
            .worth_compacting(1_000_000 + 30_000, claude_threshold, claude_life)
            .is_some_and(|idle| idle < claude_min));
        assert!(meter
            .worth_compacting(1_000_000 + 2 * 60_000, claude_threshold, claude_life)
            .is_some_and(|idle| idle < claude_min));
        // 40m idle is eligible to compact before sleep while cache is still warm
        assert!(meter
            .worth_compacting(1_000_000 + 40 * 60_000, claude_threshold, claude_life)
            .is_some_and(|idle| idle >= claude_min));

        let agy_meter = Meter::default();
        agy_meter.take_up(KeptMeter {
            last_call_ms: 1_000_000,
            context: 130_000,
            first_context: 0,
            window: 1_000_000,
            compacted: false,
            keeps_history: false,
            forgot_at: 0,
            needs_after_compaction: false,
        });
        let agy_life = cache_ms_for("antigravity").unwrap();
        let agy_min = sleep_compact_ms_for("antigravity").unwrap();
        let agy_threshold = idle_compact_tokens("antigravity", None, Some(1_000_000), false);
        assert!(agy_meter
            .worth_compacting(1_000_000 + 2 * 60_000, agy_threshold, agy_life)
            .is_some_and(|idle| idle < agy_min));
        assert!(agy_meter
            .worth_compacting(1_000_000 + 3 * 60_000, agy_threshold, agy_life)
            .is_some_and(|idle| idle >= agy_min));
    }

    #[test]
    fn compaction_over_clears_compacting_wake_lock_immediately() {
        let meter = Meter::default();
        meter.compacting_since.store(epoch_ms(), Ordering::Release);
        assert!(meter.compacting());
        meter.compaction_over();
        assert!(!meter.compacting());
    }

    #[test]
    fn compacted_marks_after_compaction_pending_across_sleep_and_clears_once_taken() {
        let meter = Meter::default();
        assert!(!meter.take_after_compaction());
        meter.compacted(20_000);
        let kept = meter.kept();
        let restored = Meter::default();
        restored.take_up(kept);
        assert!(restored.take_after_compaction());
        assert!(!restored.take_after_compaction());

        restored.compacted(15_000);
        restored.mark_after_compaction_delivered();
        assert!(!restored.take_after_compaction());
    }

    #[test]
    fn assemble_after_compaction_preserves_continuity_and_facts_when_rules_exceed_budget() {
        let huge_brief = (0..220)
            .map(|i| format!("- #{i} A long project rule that keeps repeating across many lines"))
            .collect::<Vec<_>>()
            .join("\n");
        let continuity = "\
Open person requests:
- #2973 Redesign Work hub (in progress, 2 h ago)

Recent un-asked artifacts (last 72h):
- art-1 \"Work UI Prototype\" (@Designer, 3 h ago)"
            .to_owned();
        let facts = "Sikemux's facts as the session goes on after its compaction:\n- Your worker @Designer: UI spec. Working".to_owned();

        let rendered = assemble_after_compaction(
            Some(huge_brief),
            Some(continuity.clone()),
            Some(facts.clone()),
            HOOK_CHARS,
        )
        .expect("expected post-compaction text");

        assert!(rendered.chars().count() <= HOOK_CHARS);
        assert!(rendered.contains("Open person requests:\n- #2973 Redesign Work hub"));
        assert!(rendered
            .contains("Recent un-asked artifacts (last 72h):\n- art-1 \"Work UI Prototype\""));
        assert!(rendered.contains(&facts));
        assert!(rendered.contains("use memory_list for the rest"));
    }

    #[test]
    fn assemble_after_compaction_uses_work_tools_hint_when_tail_clips() {
        let huge_facts = format!(
            "Sikemux's facts as the session goes on after its compaction:\n{}",
            (0..80)
                .map(|i| format!(
                    "- A call to the person from @Worker{i}, open 2 h ago: Long open work item number {i} with extra details"
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let rendered = assemble_after_compaction(
            Some("Rules:\n- #1 Keep responses concise.".to_owned()),
            None,
            Some(huge_facts),
            HOOK_CHARS,
        )
        .expect("expected post-compaction text");

        assert!(rendered.chars().count() <= HOOK_CHARS);
        assert!(rendered.contains(sikemux_base::cli::tool_hints::WORKER_LIST));
        assert!(rendered.contains(sikemux_base::cli::tool_hints::WORK_READ));
        assert!(rendered.contains(sikemux_base::cli::tool_hints::PAGE_LIST));
        assert!(!rendered.contains("use memory_list for the rest"));
    }

    #[test]
    fn provider_cache_and_compaction_windows_cover_all_supported_harnesses() {
        assert_eq!(idle_compact_ms_for("Claude"), Some(IDLE_COMPACT_MS));
        assert_eq!(sleep_compact_ms_for("claude"), Some(SLEEP_COMPACT_MS));
        assert_eq!(
            idle_compact_ms_for("antigravity"),
            Some(ANTIGRAVITY_IDLE_COMPACT_MS)
        );
        assert_eq!(
            sleep_compact_ms_for("Antigravity"),
            Some(ANTIGRAVITY_SLEEP_COMPACT_MS)
        );
        for short in ["codex", "Codex", "opencode", "omp", "pi"] {
            assert!(
                cache_ms_for(short).is_some(),
                "missing cache window for {short}"
            );
            assert_eq!(idle_compact_ms_for(short), Some(SHORT_IDLE_COMPACT_MS));
            assert_eq!(sleep_compact_ms_for(short), Some(SHORT_SLEEP_COMPACT_MS));
        }
        for local in ["omlx", "OMLX", "local"] {
            assert!(
                cache_ms_for(local).is_some(),
                "missing cache window for {local}"
            );
            assert_eq!(idle_compact_ms_for(local), Some(LOCAL_IDLE_COMPACT_MS));
            assert_eq!(sleep_compact_ms_for(local), Some(LOCAL_SLEEP_COMPACT_MS));
        }
        assert_eq!(cache_ms_for("unknown-harness"), None);
        assert_eq!(idle_compact_ms_for("unknown-harness"), None);
    }

    #[test]
    fn antigravity_keep_list_fits_focus_cap_and_keeps_latest_person_message() {
        let max_chars = keep_list_budget("antigravity");
        let rules = (0..60)
            .map(|i| format!("- #{i} Keep rule number {i} active across every single compaction."))
            .collect::<Vec<_>>()
            .join("\n");
        let continuity = "Open person requests:\n- #2973 Check next nightly build";
        let open: Vec<String> = (0..40)
            .map(|i| format!("- @Worker{i}: waiting on CI build #{i} for branch fix/item-{i}"))
            .collect();
        let latest = "So when are we getting the next nightly?";
        let kept = format_keep_list(max_chars, Some(&rules), Some(continuity), &open, |budget| {
            assert!(
                budget >= latest.len() + 3,
                "remaining budget {budget} must fit the latest person message"
            );
            vec!["Earlier question".to_owned(), latest.to_owned()]
        });
        assert!(
            kept.chars().count() <= max_chars,
            "Antigravity keep_list ({} chars) must fit within {max_chars} chars",
            kept.chars().count()
        );
        assert!(
            kept.contains(latest),
            "keep_list must include the latest person message: {kept}"
        );
    }

    #[tokio::test]
    async fn compact_over_cap_defers_while_working_and_fires_once_turn_finishes() {
        let launch = sikemux_wire::protocol::ChatLaunch {
            agent_id: "agent-chief".to_owned(),
            provider: "antigravity".to_owned(),
            program: std::path::PathBuf::from("agy"),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            permission_mode: crate::launch::PermissionMode::Bypass,
            model: Some("gemini-4-neon".to_owned()),
            model_provider: None,
            effort: None,
            resume_id: None,
            mcp_servers: Vec::new(),
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, _rx) = Chat::for_test(launch, true);
        chat.mark_ready(sikemux_wire::protocol::ChatStart {
            session_id: "ses-chief".to_owned(),
            capabilities: serde_json::json!({}),
            setup: serde_json::json!({}),
        });
        chat.start_prompted();
        chat.begin_turn();
        chat.meter.note_window(1_000_000);
        chat.meter.called(160_000);

        // Mid-turn usage crossing the 150K cap must NOT trigger compaction while active.
        assert!(!compact_over_cap_when(&chat, false, epoch_ms()));
        assert!(!chat.meter.compacting());
        assert!(!chat.meter.is_compacted());

        // Once the turn finishes cleanly, over-cap compaction fires while idle.
        chat.finish_turn(serde_json::json!({ "stopReason": "end_turn" }));
        assert!(compact_over_cap_when(&chat, false, epoch_ms()));
        assert!(chat.meter.compacting());
    }

    #[test]
    fn six_harness_idle_dispatch_and_cache_matrix() {
        let is_handoff = |cmd: Option<ChatCommand>| matches!(cmd, Some(ChatCommand::TakeHandoff));
        let is_compact = |cmd: Option<ChatCommand>| matches!(cmd, Some(ChatCommand::Compact));

        // Persistent seats with rotation ON: only Claude takes a handoff note; Antigravity and
        // OpenCode fall back to Compact; Codex/Grok/Empryo defer to cache-expired rotation.
        assert!(is_handoff(idle_command_for("claude", true, true)));
        assert!(is_compact(idle_command_for("antigravity", true, true)));
        assert!(is_compact(idle_command_for("opencode", true, true)));
        assert!(idle_command_for("codex", true, true).is_none());
        assert!(idle_command_for("grok", true, true).is_none());
        assert!(idle_command_for("empryo", true, true).is_none());

        // Rotation OFF: compactable harnesses compact, non-compactable never dispatch.
        assert!(is_compact(idle_command_for("claude", true, false)));
        assert!(is_compact(idle_command_for("antigravity", true, false)));
        assert!(is_compact(idle_command_for("opencode", true, false)));
        assert!(idle_command_for("codex", true, false).is_none());
        assert!(idle_command_for("grok", true, false).is_none());
        assert!(idle_command_for("empryo", true, false).is_none());

        // Non-compactable providers (Codex) never advertise summarise=true on cache expiry.
        let meter = KeptMeter {
            last_call_ms: 1_000,
            context: 220_000,
            first_context: 50_000,
            window: 400_000,
            compacted: false,
            keeps_history: false,
            forgot_at: 0,
            needs_after_compaction: false,
        };
        let codex_expired = expired_from("codex", None, meter, 1_000 + 6 * 60_000).unwrap();
        assert!(!codex_expired.summarise);
        let agy_expired = expired_from("antigravity", None, meter, 1_000 + 6 * 60_000).unwrap();
        assert!(agy_expired.summarise);
    }

    #[test]
    fn compaction_failed_clears_compacted_flag_and_wake_lock() {
        let meter = Meter::default();
        meter.compacted.store(true, Ordering::Release);
        meter.compacting_since.store(epoch_ms(), Ordering::Release);
        assert!(meter.is_compacted());
        assert!(meter.compacting());

        meter.compaction_failed();
        assert!(!meter.is_compacted());
        assert!(!meter.compacting());
    }
}
