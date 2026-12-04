use serde_json::{json, Value};

pub const CLAUDE_WINDOW: u64 = 183_000;
pub const ANTIGRAVITY_AUTO_COMPACT: u64 = 150_000;
pub const ANTIGRAVITY_MID_TURN_COMPACT_STEP: u64 = 30_000;
pub const ANTIGRAVITY_MAX_MID_TURN_COMPACTIONS: u32 = 8;
pub const ANTIGRAVITY_COMPACT_ENV_KEY: &str = "AGY_CLI_AUTO_COMPACT_OVERRIDE";
const FABLE_WINDOW: u64 = 283_000;
const RESERVE: u64 = 33_000;
pub const KEEP_HOOK: &str = "sikemux-keep";
pub const AFTER_COMPACT_HOOK: &str = "sikemux-after-compact";
pub const TOOL_HOOK: &str = "sikemux-tool";

pub const IDLE_FOCUS: &str = "Keep what the person asked for and decided, and the work still open.";

pub fn claude_window(model: Option<&str>) -> u64 {
    claude_compact_window(model, None)
}

pub fn claude_compact_window(model: Option<&str>, size: Option<u64>) -> u64 {
    let known = size.filter(|&window| window > 0).or_else(|| {
        model
            .filter(|model| crate::launch::claude_model::names_long_window(model))
            .map(|_| crate::launch::claude_model::LONG_WINDOW)
    });
    if let Some(window) = known {
        if window >= 500_000 {
            return window_pct(window, 80, 400_000, 850_000);
        }
        if window > 200_000 {
            return window.saturating_sub(RESERVE).max(FABLE_WINDOW);
        }
    }
    if model.is_some_and(|model| model.contains("fable")) {
        FABLE_WINDOW
    } else {
        CLAUDE_WINDOW
    }
}

pub fn antigravity_compact_at(window: u64) -> u64 {
    window_pct(window, 75, ANTIGRAVITY_AUTO_COMPACT, 750_000)
}

pub fn antigravity_mid_turn_step(window: u64) -> u64 {
    window_pct(window, 10, ANTIGRAVITY_MID_TURN_COMPACT_STEP, 100_000)
}

pub fn effective_window(provider: &str, model: Option<&str>) -> u64 {
    let lower = model.map(str::to_ascii_lowercase);
    let m = lower.as_deref().unwrap_or("");
    if m.contains("[1m]") || m.contains("-1m") || m.ends_with("1m") {
        return 1_000_000;
    }
    match provider {
        "claude" => claude_window(model),
        "antigravity" => {
            if m.contains("claude") {
                200_000
            } else {
                1_000_000
            }
        }
        "gemini" => 1_000_000,
        "codex" | "openai" if m.contains("gpt-5") || m.contains("o3") || m.contains("o4") => {
            400_000
        }
        _ => 200_000,
    }
}

pub fn effective_window_with(provider: &str, model: Option<&str>, reported: Option<u64>) -> u64 {
    if let Some(window) = reported.filter(|&window| window > 0) {
        return window;
    }
    effective_window(provider, model)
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
