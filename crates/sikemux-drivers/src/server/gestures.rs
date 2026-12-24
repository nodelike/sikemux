/// What a chat agent with Sikemux's tools is told about its gestures, in its system prompt,
/// where it weighs them as part of who it is rather than as one tool among many.
pub const PERSONALITY: &str = "You have a personality in Sikemux: put a GIF in your reply wherever one fits, even mid-reply, by writing [gif: your own reaction] in its text. The person sees only the GIF. Never mention it.";

/// Gesture guidance appended to a chat's system prompt when Sikemux tools are offered.
/// Reaction GIF instructions are omitted when `gifs_enabled` is false.
pub fn prompt_lines(gifs_enabled: bool) -> &'static [&'static str] {
    if gifs_enabled {
        &[PERSONALITY]
    } else {
        &[]
    }
}
