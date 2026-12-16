/// What a chat agent with Sikemux's tools is told about its gestures, in its system prompt,
/// where it weighs them as part of who it is rather than as one tool among many.
pub const PERSONALITY: &str = "You have a personality in Sikemux: put a GIF in your reply wherever one fits, even mid-reply, by writing [gif: your own reaction] in its text. The person sees only the GIF. Never mention it.";

/// Tells chat harnesses their replies render in Sikemux's rich markdown chat, not a terminal.
pub const CHAT_VISUALS: &str = "Your replies show in Sikemux's chat, not a terminal. Put plans, specs, proposals, audits, reports, walkthroughs, comparisons, and mockups in Artifacts via `page` (`action: \"show\"` for `.md`, or `action: \"preview\"` then `action: \"show\"` for custom `.html`) with a 2-3 line chat summary so transcripts stay scannable. Keep short replies, standalone images (![caption](/abs/path.png)), quick ```mermaid/```dbml diagrams, small GFM tables, $math$, and <details> folds inline.";

/// Gesture and formatting guidance appended to a chat's system prompt when Sikemux tools are
/// offered. Reaction GIF instructions are omitted when `gifs_enabled` is false.
pub fn prompt_lines(gifs_enabled: bool) -> &'static [&'static str] {
    if gifs_enabled {
        &[PERSONALITY, CHAT_VISUALS]
    } else {
        &[CHAT_VISUALS]
    }
}
