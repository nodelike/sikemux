use super::count_tokens;
use super::transcript_state_before;
use super::{codex_indexed_titles, codex_sessions, file_stamp, indexed, read_rollout};
use crate::agent_catalog::AgentKind;
use crate::sessions::index::Indexed;
use crate::sessions::tokens::{ReadState, TokenCount};
use crate::sessions::FileStamp;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

fn read(path: &Path, stamp: FileStamp) -> Arc<Indexed> {
    indexed(AgentKind::Codex, path, stamp, || read_rollout(path))
}

#[test]
fn codex_title_reads_the_current_user_message_shape() {
    let mut transcript = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        transcript,
        r#"{{"type":"session_meta","payload":{{"id":"session-1","cwd":"/repo"}}}}"#
    )
    .unwrap();
    writeln!(
        transcript,
        r#"{{"type":"event_msg","payload":{{"type":"user_message","message":"Explain this codebase"}}}}"#
    )
    .unwrap();
    transcript.flush().unwrap();

    assert_eq!(
        read_rollout(transcript.path()).title.as_deref(),
        Some("Explain this codebase")
    );
}

#[test]
fn codex_sessions_use_the_latest_indexed_thread_name() {
    let root = tempfile::tempdir().unwrap();
    let sessions_dir = root.path().join("sessions");
    std::fs::create_dir(&sessions_dir).unwrap();
    std::fs::write(
        root.path().join("session_index.jsonl"),
        concat!(
            "{\"id\":\"session-1\",\"thread_name\":\"Initial title\"}\n",
            "{\"id\":\"session-1\",\"thread_name\":\"Add draggable project sorting\"}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        sessions_dir.join("rollout-session-1.jsonl"),
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"session-1\",\"cwd\":\"/repo\"}}\n",
    )
    .unwrap();

    assert_eq!(
        codex_indexed_titles(root.path())
            .get("session-1")
            .map(String::as_str),
        Some("Add draggable project sorting")
    );
    let sessions = codex_sessions("/repo", root.path().to_str());
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "Add draggable project sorting");
}

#[test]
fn codex_index_is_reparsed_only_after_the_file_changes() {
    let root = tempfile::tempdir().unwrap();
    let index = root.path().join("session_index.jsonl");
    std::fs::write(&index, "{\"id\":\"session-1\",\"thread_name\":\"First\"}\n").unwrap();
    let first = codex_indexed_titles(root.path());
    assert!(Arc::ptr_eq(&first, &codex_indexed_titles(root.path())));

    std::fs::write(
        &index,
        concat!(
            "{\"id\":\"session-1\",\"thread_name\":\"First\"}\n",
            "{\"id\":\"session-2\",\"thread_name\":\"Second\"}\n"
        ),
    )
    .unwrap();
    let reparsed = codex_indexed_titles(root.path());
    assert!(!Arc::ptr_eq(&first, &reparsed));
    assert_eq!(
        reparsed.get("session-2").map(String::as_str),
        Some("Second")
    );
}

#[test]
fn a_rollout_header_is_read_once_per_write() {
    let root = tempfile::tempdir().unwrap();
    let rollout = root.path().join("rollout-session-1.jsonl");
    std::fs::write(
        &rollout,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"session-1\",\"cwd\":\"/repo\"}}\n",
    )
    .unwrap();

    let stamp = file_stamp(&rollout);
    let first = read(&rollout, stamp);
    assert_eq!(first.cwd.as_deref(), Some("/repo"));
    assert!(Arc::ptr_eq(&first, &read(&rollout, stamp)));

    std::fs::remove_file(&rollout).unwrap();
    assert!(read(&rollout, stamp).cwd.is_some());
    assert!(read(&rollout, file_stamp(&rollout)).cwd.is_none());
}

#[test]
fn the_index_rereads_a_transcript_after_a_same_tick_append() {
    let mut transcript = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        transcript,
        r#"{{"type":"session_meta","payload":{{"id":"session-1","cwd":"/repo"}}}}"#
    )
    .unwrap();
    transcript.flush().unwrap();
    let first_stamp = file_stamp(transcript.path());
    assert_eq!(read(transcript.path(), first_stamp).title, None);

    writeln!(
        transcript,
        r#"{{"type":"event_msg","payload":{{"type":"user_message","message":"Hello"}}}}"#
    )
    .unwrap();
    transcript.flush().unwrap();
    let second_stamp = file_stamp(transcript.path());
    assert_ne!(first_stamp.len, second_stamp.len);
    assert_eq!(
        read(transcript.path(), second_stamp).title.as_deref(),
        Some("Hello")
    );
}

#[test]
fn a_repeated_codex_report_counts_once() {
    let report = |total: u64, input: u64, cached: u64, output: u64| {
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"total_tokens":{total}}},"last_token_usage":{{"input_tokens":{input},"cached_input_tokens":{cached},"output_tokens":{output}}}}}}}}}"#
        )
    };
    let text = [
        report(100, 90, 60, 10),
        report(100, 90, 60, 10),
        report(150, 45, 40, 5),
    ]
    .join("\n");
    let (tally, state) = count_tokens(&text, ReadState::default());
    assert_eq!(
        tally.0[0].count,
        TokenCount {
            input: 35,
            output: 15,
            cache_read: 100,
            cache_write: 0
        }
    );
    assert_eq!(state.mark, "150");
}

#[test]
fn transcript_state_before_reads_last_settings_before_offset() {
    let mut transcript = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        transcript,
        r#"{{"type":"turn_context","payload":{{"model":"gpt-5.3"}}}}"#
    )
    .unwrap();
    writeln!(
        transcript,
        r#"{{"type":"event_msg","payload":{{"type":"thread_settings_applied","thread_settings":{{"service_tier":"priority"}}}}}}"#
    )
    .unwrap();
    transcript.flush().unwrap();
    let before = transcript.as_file().metadata().unwrap().len();
    writeln!(
        transcript,
        r#"{{"type":"turn_context","payload":{{"model":"gpt-5.4","service_tier":"standard"}}}}"#
    )
    .unwrap();
    transcript.flush().unwrap();

    assert_eq!(
        transcript_state_before(transcript.path(), before),
        Some(ReadState {
            mark: String::new(),
            model: "gpt-5.3".into(),
            speed: "fast".into(),
        })
    );
    let after = transcript.as_file().metadata().unwrap().len();
    assert_eq!(
        transcript_state_before(transcript.path(), after),
        Some(ReadState {
            mark: String::new(),
            model: "gpt-5.4".into(),
            speed: "standard".into(),
        })
    );
}
