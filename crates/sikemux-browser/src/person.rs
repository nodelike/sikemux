//! When the person last typed in each tab, so an agent never moves a page out
//! from under them, such as one they are paying or signing in on, and which
//! tabs they have clicked or typed in, so tidying up never closes those.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;

const RECENT: Duration = Duration::from_secs(60);

static TYPED: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
static TOUCHED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

#[cfg(target_os = "macos")]
pub(crate) fn typed_in(tab_id: &str) {
    touched(tab_id);
    let now = Instant::now();
    let mut typed = TYPED.locked();
    typed.retain(|(id, at)| id != tab_id && now.duration_since(*at) < RECENT);
    typed.push((tab_id.to_owned(), now));
}

/// When the person last typed in the tab via a real OS key event, if recently.
pub(crate) fn last_typed_at(tab_id: &str) -> Option<Instant> {
    TYPED
        .locked()
        .iter()
        .find(|(id, _)| id == tab_id)
        .map(|(_, at)| *at)
        .filter(|at| at.elapsed() < RECENT)
}

/// How long ago the person typed in the tab, if they did lately.
pub(crate) fn typed_lately(tab_id: &str) -> Option<Duration> {
    last_typed_at(tab_id).map(|at| at.elapsed())
}

/// Refuses to move a tab the person typed in lately.
pub(crate) fn leave_be(tab_id: &str) -> Result<(), String> {
    match typed_lately(tab_id) {
        Some(ago) => Err(format!(
            "the person typed in this tab {}s ago, so it was left where it is; use browser_navigate with newTab: true to look elsewhere",
            ago.as_secs()
        )),
        None => Ok(()),
    }
}

/// The person clicked or typed in the tab.
#[cfg(target_os = "macos")]
pub(crate) fn touched(tab_id: &str) {
    TOUCHED
        .locked()
        .get_or_insert_with(HashSet::new)
        .insert(tab_id.to_owned());
}

pub(crate) fn has_touched(tab_id: &str) -> bool {
    TOUCHED
        .locked()
        .as_ref()
        .is_some_and(|tabs| tabs.contains(tab_id))
}

/// Forgets the person's clicks and typing in the tab, once it closes or the
/// agent takes it to another site.
pub(crate) fn untouched(tab_id: &str) {
    if let Some(tabs) = TOUCHED.locked().as_mut() {
        tabs.remove(tab_id);
    }
}

/// Clears both the post-typing cooldown and touched state on explicit hand-back
/// so the owning agent can resume driving the tab immediately.
pub(crate) fn release_person_lock(tab_id: &str) {
    TYPED.locked().retain(|(id, _)| id != tab_id);
    untouched(tab_id);
}

#[cfg(test)]
pub(crate) fn note_typed_for_test(tab_id: &str) {
    TOUCHED
        .locked()
        .get_or_insert_with(HashSet::new)
        .insert(tab_id.to_owned());
    let now = Instant::now();
    let mut typed = TYPED.locked();
    typed.retain(|(id, _)| id != tab_id);
    typed.push((tab_id.to_owned(), now));
}
