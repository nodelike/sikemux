//! How much of a turn's working steps a chat shows, as the person set it.

use gpui_kit::{App, Global};
use sikemux_view::prefs::ChatDetail;

struct Chosen(ChatDetail);

impl Global for Chosen {}

/// Sets the detail level every chat draws at; false when it already was.
pub fn set(detail: ChatDetail, cx: &mut App) -> bool {
    if cx
        .try_global::<Chosen>()
        .is_some_and(|kept| kept.0 == detail)
    {
        return false;
    }
    cx.set_global(Chosen(detail));
    true
}

/// The detail level chats currently draw at.
pub fn current(cx: &App) -> ChatDetail {
    cx.try_global::<Chosen>()
        .map_or(ChatDetail::default(), |kept| kept.0)
}
