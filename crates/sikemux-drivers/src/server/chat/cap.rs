use serde_json::{json, Value};

pub const CLAUDE_WINDOW: u64 = 183_000;
pub const ANTIGRAVITY_AUTO_COMPACT: u64 = 140_000;
pub const ANTIGRAVITY_CLI_AUTO_COMPACT: u64 = 240_000;
pub const ANTIGRAVITY_COMPACT_FOCUS_CHARS: usize = 4_000;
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
    let base = if model.is_some_and(|model| model.contains("fable")) {
        FABLE_WINDOW
    } else {
        CLAUDE_WINDOW
    };
    match size.filter(|&window| window > 0) {
        Some(window) => window.min(base),
        None => base,
    }
}

pub fn antigravity_compact_at(window: u64) -> u64 {
    if window == 0 {
        return ANTIGRAVITY_AUTO_COMPACT;
    }
    window_pct(window, 75, 64_000, ANTIGRAVITY_AUTO_COMPACT)
}

/// Mid-turn safety ceiling passed to `AGY_CLI_AUTO_COMPACT_OVERRIDE`, kept strictly above
/// [`antigravity_compact_at`] so idle between-turns compaction handles turns that finish near
/// 140K instead of letting `agy` auto-compact mid-turn over an unanswered user request.
pub fn antigravity_cli_compact_at(window: u64) -> u64 {
    if window == 0 {
        return 180_000;
    }
    window_pct(window, 90, 80_000, ANTIGRAVITY_CLI_AUTO_COMPACT)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_compact_fallback_cap_is_140k() {
        assert_eq!(ANTIGRAVITY_AUTO_COMPACT, 140_000);
        assert_eq!(antigravity_compact_at(0), 140_000);
        assert_eq!(antigravity_compact_at(200_000), 140_000);
        assert_eq!(antigravity_compact_at(1_000_000), 140_000);
        assert_eq!(antigravity_compact_at(100_000), 75_000);

        assert_eq!(antigravity_cli_compact_at(0), 180_000);
        assert_eq!(antigravity_cli_compact_at(100_000), 90_000);
        assert_eq!(antigravity_cli_compact_at(200_000), 180_000);
        assert_eq!(antigravity_cli_compact_at(1_000_000), 240_000);
        for window in [100_000, 200_000, 1_000_000] {
            assert!(
                antigravity_compact_at(window) < antigravity_cli_compact_at(window),
                "mid-turn override must stay above idle cap for window {window}"
            );
            assert!(
                antigravity_cli_compact_at(window) < window,
                "mid-turn override must stay below hard window {window}"
            );
        }
    }
}
