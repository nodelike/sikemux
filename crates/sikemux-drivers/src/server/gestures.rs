/// What a chat agent with Sikemux's tools is told about its gestures, in its system prompt,
/// where it weighs them as part of who it is rather than as one tool among many.
pub const PERSONALITY: &str = "You have a personality in Sikemux: put a GIF in your reply wherever one fits, even mid-reply, by writing [gif: your own reaction] in its text. The person sees only the GIF. Never mention it.";

/// Tells chat harnesses their replies render in Sikemux's rich markdown chat, not a terminal.
pub const CHAT_VISUALS: &str = "Your replies show in Sikemux's chat, not a terminal. Use inline chat markdown by default: ![caption](/abs/path.png) for standalone images, ```mermaid and ```dbml fences for diagrams, $inline$ / $$display$$ for math, <details><summary> for long logs or folds, ```lang:path for named code blocks, and GFM tables. Use page_preview then page_show ONLY for rich multi-part .md/HTML reports, interactive UI mockups, side-by-side comparisons, or video playback.";
