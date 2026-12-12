use serde_json::json;

use super::*;

fn event(kind: ChatEventKind, n: u64) -> ChatEvent {
    ChatEvent {
        kind,
        payload: json!({ "n": n }),
    }
}

fn read(history: &History, lo: u64, hi: u64) -> Vec<u64> {
    history
        .reader()
        .unwrap()
        .map(|reader| reader.range(lo, hi).unwrap())
        .unwrap_or_default()
        .iter()
        .map(|(_, event)| event.payload["n"].as_u64().unwrap_or(u64::MAX))
        .collect()
}

/// Three events a turn: the turn starting, a reply, and the turn ending.
fn turns(history: &mut History, count: u64) {
    for turn in 0..count {
        let base = turn * 3;
        history.append(
            base,
            base,
            &event(ChatEventKind::TurnStarted, base),
            true,
            true,
        );
        history.append(
            base + 1,
            base + 1,
            &event(ChatEventKind::Error, base + 1),
            false,
            false,
        );
        history.append(
            base + 2,
            base + 2,
            &event(ChatEventKind::TurnCompleted, base + 2),
            false,
            false,
        );
    }
}

#[test]
fn reads_any_stretch_of_the_chat_by_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    turns(&mut history, 5);
    assert_eq!(read(&history, 3, 9), [3, 4, 5, 6, 7, 8]);
    assert_eq!(read(&history, 4, 7), [4, 5, 6]);
    assert_eq!(read(&history, 12, 100), [12, 13, 14]);
    assert!(read(&history, 9, 9).is_empty());
}

#[test]
fn a_rewind_forgets_from_its_turn_and_keeps_writing_after() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    turns(&mut history, 4);
    history.truncate(6);
    assert_eq!(read(&history, 0, 100), [0, 1, 2, 3, 4, 5]);
    history.append(20, 20, &event(ChatEventKind::TurnStarted, 20), true, true);
    assert_eq!(read(&history, 0, 100), [0, 1, 2, 3, 4, 5, 20]);
}

#[test]
fn a_rewind_to_an_event_that_starts_no_page_forgets_everything() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    turns(&mut history, 3);
    history.truncate(4);
    assert!(read(&history, 0, 100).is_empty());
}

#[test]
fn answered_permission_requests_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    history.append(0, 0, &event(ChatEventKind::TurnStarted, 0), true, true);
    history.append(
        1,
        1,
        &event(ChatEventKind::PermissionRequest, 1),
        false,
        false,
    );
    history.append(2, 2, &event(ChatEventKind::TurnCompleted, 2), false, false);
    assert_eq!(read(&history, 0, 3), [0, 2]);
}

#[test]
fn past_its_size_the_oldest_half_goes() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    turns(&mut history, 10);
    let size = history.bytes;
    let mut history = History::open(dir.path(), "capped", size - 1);
    turns(&mut history, 10);
    assert!(history.bytes < size);
    let first = history.first().unwrap();
    assert!(first > 0 && first.is_multiple_of(3));
    assert_eq!(read(&history, 0, 30), (first..30).collect::<Vec<_>>());
}

#[test]
fn the_file_goes_with_the_chat_unless_the_chat_can_be_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    turns(&mut history, 1);
    let path = history.path.clone();
    assert!(path.exists());
    drop(history);
    assert!(!path.exists());

    let mut history = History::open(dir.path(), "closed", MAX_HISTORY_BYTES);
    turns(&mut history, 1);
    history.outlive_chat(true);
    let path = history.path.clone();
    drop(history);
    assert!(path.exists());
}

#[test]
fn release_restores_unlinked_plain_file_for_handover() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "unlinked", MAX_HISTORY_BYTES);
    turns(&mut history, 2);
    let path = history.path.clone();
    fs::remove_file(&path).unwrap();
    assert!(!path.exists());

    history.append(6, 6, &event(ChatEventKind::TurnStarted, 6), true, true);
    history.append(7, 7, &event(ChatEventKind::TurnCompleted, 7), false, false);
    let state = history.release();
    assert!(path.is_file());

    let reopened = History::reopen(state);
    assert_eq!(read(&reopened, 0, 10), [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn reopen_recovers_writable_file_when_plain_missing_after_handover() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), "missing", MAX_HISTORY_BYTES);
    turns(&mut history, 2);
    let path = history.path.clone();
    let state = history.release();
    fs::remove_file(&path).unwrap();

    let mut reopened = History::reopen(state);
    assert!(reopened.first().is_some());
    assert_eq!(reopened.next(), 0);
    reopened.append(6, 6, &event(ChatEventKind::TurnStarted, 6), true, true);
    reopened.append(7, 7, &event(ChatEventKind::TurnCompleted, 7), false, false);
    reopened.outlive_chat(true);
    drop(reopened);

    let mut recovered = Vec::new();
    let _ = History::recover(dir.path(), "missing", MAX_HISTORY_BYTES, |item| {
        recovered.push(item.event.payload["n"].as_u64().unwrap());
    });
    assert_eq!(recovered, [6, 7]);
}
