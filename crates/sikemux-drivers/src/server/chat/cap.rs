use serde_json::{json, Value};

/// Every Claude chat but a Fable one is launched with this window. Claude compacts about 33K
/// tokens under it, so near 150K.
pub const CLAUDE_WINDOW: u64 = 183_000;
/// Antigravity ACP sessions are compacted once context crosses this size (both mid-turn at
/// clean step boundaries and right after a turn finishes idle).
pub const ANTIGRAVITY_AUTO_COMPACT: u64 = 150_000;
/// Minimum additional tokens after a mid-turn compaction before compacting again if the summary
/// itself stayed near or above [`ANTIGRAVITY_AUTO_COMPACT`].
pub const ANTIGRAVITY_MID_TURN_COMPACT_STEP: u64 = 30_000;
/// Upper bound on automatic mid-turn compactions within a single turn.
pub const ANTIGRAVITY_MAX_MID_TURN_COMPACTIONS: u32 = 8;
/// Env var honored by Antigravity CLI (ignored by `agy acp` as of 1.5.20, kept for terminal/future ACP).
pub const ANTIGRAVITY_COMPACT_ENV: (&str, &str) = ("AGY_CLI_AUTO_COMPACT_OVERRIDE", "150K");
/// A Fable chat compacts near 250K instead: at 150K it ran out of room twice as fast as Opus,
/// and its cheap cache reads make the larger context cost no more than the extra compactions.
const FABLE_WINDOW: u64 = 283_000;
const RESERVE: u64 = 33_000;
/// The callbacks Claude calls before it compacts and as it starts again after.
pub const KEEP_HOOK: &str = "sikemux-keep";
pub const AFTER_COMPACT_HOOK: &str = "sikemux-after-compact";
/// The callback Claude calls before each tool, so a handoff note runs none, even one the
/// person's settings allow without asking.
pub const TOOL_HOOK: &str = "sikemux-tool";

/// What the core asks for when it compacts an idle chat itself.
pub const IDLE_FOCUS: &str = "Keep what the person asked for and decided, and the work still open.";

/// The window a Claude chat launched with `model` is given.
pub fn claude_window(model: Option<&str>) -> u64 {
    if model.is_some_and(|model| model.contains("fable")) {
        FABLE_WINDOW
    } else {
        CLAUDE_WINDOW
    }
}

/// Effective context window in tokens for `provider` and `model`, used to scale rotation,
/// compaction, and handoff budgets relative to the active model instead of fixed walls.
pub fn effective_window(provider: &str, model: Option<&str>) -> u64 {
    let lower = model.map(str::to_ascii_lowercase);
    let m = lower.as_deref().unwrap_or("");
    if m.contains("[1m]") || m.contains("-1m") || m.ends_with("1m") {
        return 1_000_000;
    }
    match provider {
        "claude" => claude_window(model),
        "antigravity" => 200_000,
        "gemini" => 1_000_000,
        "codex" | "openai" => {
            if m.contains("gpt-5") || m.contains("o3") || m.contains("o4") {
                400_000
            } else {
                200_000
            }
        }
        _ => 200_000,
    }
}

/// Computes `pct` percent of `window`, clamped to `[min, max]`.
pub fn window_pct(window: u64, pct: u64, min: u64, max: u64) -> u64 {
    (window.saturating_mul(pct) / 100).clamp(min, max)
}

/// Computes a character budget as `basis_points` (1/10_000) of `window` tokens (~4 chars/token),
/// clamped to `[min, max]`.
pub fn window_chars(window: u64, basis_points: u64, min: usize, max: usize) -> usize {
    let chars = window.saturating_mul(basis_points).saturating_mul(4) / 10_000;
    usize::try_from(chars).unwrap_or(max).clamp(min, max)
}

/// Tokens of context at which Claude compacts a session launched with `window` whose model's
/// own window is `size`.
pub fn compact_at(size: u64, window: u64) -> u64 {
    size.min(window).saturating_sub(RESERVE)
}

/// The hooks a Claude chat registers as it starts. Every chat is told what to keep before a
/// compaction and handed Sikemux's words back after it; only one that `rotates` has its tools
/// refused while it writes a handoff note.
pub fn claude_hooks(rotates: bool) -> Value {
    let mut hooks = json!({
        "PreCompact": [{ "hookCallbackIds": [KEEP_HOOK] }],
        "SessionStart": [{ "matcher": "compact", "hookCallbackIds": [AFTER_COMPACT_HOOK] }],
    });
    if rotates {
        if let Some(map) = hooks.as_object_mut() {
            map.insert(
                "PreToolUse".into(),
                json!([{ "hookCallbackIds": [TOOL_HOOK] }]),
            );
        }
    }
    hooks
}
