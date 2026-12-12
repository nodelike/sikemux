use super::count_tokens;
use super::{claude_project_dir, claude_sessions, CLAUDE_HEAD_BYTES};
use crate::sessions::tokens::{ModelTokens, ReadState, TokenCount};

#[test]
fn project_folders_dash_every_character_claude_code_does() {
    let root = std::path::Path::new("/c");
    assert_eq!(
        claude_project_dir(root, "/Users/me/.superset/my_repo v2"),
        root.join("projects/-Users-me--superset-my-repo-v2")
    );
}

#[test]
fn claude_sessions_omit_titleless_command_artifacts() {
    let root = tempfile::tempdir().unwrap();
    let sessions_dir = root.path().join("projects").join("-repo");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(
        sessions_dir.join("conversation.jsonl"),
        "{\"type\":\"user\",\"message\":{\"content\":\"Fix top bar overlaps\"}}\n",
    )
    .unwrap();
    std::fs::write(
        sessions_dir.join("usage-command.jsonl"),
        "{\"type\":\"user\",\"message\":{\"content\":\"<command-name>/usage</command-name>\"}}\n",
    )
    .unwrap();
    std::fs::write(
        sessions_dir.join("cancelled-resume.jsonl"),
        "{\"type\":\"system\",\"subtype\":\"local_command\",\"content\":\"<command-name>/resume</command-name>\"}\n",
    )
    .unwrap();

    let sessions = claude_sessions("/repo", root.path().to_str());
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "conversation");
    assert_eq!(sessions[0].title, "Fix top bar overlaps");
}

#[test]
fn claude_titles_skip_text_the_harness_wrote_before_the_first_prompt() {
    let root = tempfile::tempdir().unwrap();
    let sessions_dir = root.path().join("projects").join("-repo");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let skill = "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"content\":\"Base directory for this skill: /skills/x\"}}\n";
    std::fs::write(
        sessions_dir.join("typed.jsonl"),
        format!("{skill}{{\"type\":\"user\",\"message\":{{\"content\":\"Polish the rail\"}}}}\n"),
    )
    .unwrap();
    std::fs::write(
        sessions_dir.join("relayed.jsonl"),
        "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"content\":\"Another Claude session sent a message\"}}\n",
    )
    .unwrap();

    let sessions = claude_sessions("/repo", root.path().to_str());
    let title = |id: &str| {
        sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.title.as_str())
    };
    assert_eq!(title("typed"), Some("Polish the rail"));
    assert_eq!(
        title("relayed"),
        Some("Another Claude session sent a message")
    );
}

#[test]
fn claude_titles_prefer_the_stored_title_over_the_generated_one() {
    let root = tempfile::tempdir().unwrap();
    let sessions_dir = root.path().join("projects").join("-repo");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(
        sessions_dir.join("renamed.jsonl"),
        concat!(
            "{\"type\":\"user\",\"message\":{\"content\":\"Rate this ContentIQ project codebase\"}}\n",
            "{\"type\":\"ai-title\",\"aiTitle\":\"Codebase rating\"}\n",
            "{\"type\":\"custom-title\",\"customTitle\":\"ContentIQ codebase quality assessment\"}\n",
        ),
    )
    .unwrap();
    std::fs::write(
        sessions_dir.join("generated.jsonl"),
        concat!(
            "{\"type\":\"user\",\"message\":{\"content\":\"check jira whats amitoj working on?\"}}\n",
            "{\"type\":\"ai-title\",\"aiTitle\":\"Amitoj work status\"}\n",
        ),
    )
    .unwrap();
    std::fs::write(
        sessions_dir.join("untitled.jsonl"),
        "{\"type\":\"user\",\"message\":{\"content\":\"What happens in this stage?\"}}\n",
    )
    .unwrap();

    let sessions = claude_sessions("/repo", root.path().to_str());
    let title = |id: &str| {
        sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| session.title.as_str())
    };

    assert_eq!(
        title("renamed"),
        Some("ContentIQ codebase quality assessment")
    );
    assert_eq!(title("generated"), Some("Amitoj work status"));
    assert_eq!(title("untitled"), Some("What happens in this stage?"));
}

#[test]
fn claude_titles_find_a_rename_past_the_head_of_a_long_transcript() {
    let root = tempfile::tempdir().unwrap();
    let sessions_dir = root.path().join("projects").join("-repo");
    std::fs::create_dir_all(&sessions_dir).unwrap();

    let mut transcript =
        String::from("{\"type\":\"user\",\"message\":{\"content\":\"Handoff details\"}}\n");
    while transcript.len() < (CLAUDE_HEAD_BYTES as usize) + 4096 {
        transcript.push_str("{\"type\":\"assistant\",\"message\":{\"content\":\"filler\"}}\n");
    }
    transcript.push_str(
        "{\"type\":\"custom-title\",\"customTitle\":\"SwishX ContentIQ V2 manual test pass\"}\n",
    );
    std::fs::write(sessions_dir.join("long.jsonl"), transcript).unwrap();

    let sessions = claude_sessions("/repo", root.path().to_str());
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "SwishX ContentIQ V2 manual test pass");
}

fn claude_line(id: &str, input: u64, output: u64, read: u64, write: u64) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"id":"{id}","model":"claude","usage":{{"input_tokens":{input},"output_tokens":{output},"cache_read_input_tokens":{read},"cache_creation_input_tokens":{write}}}}}}}"#
    )
}

#[test]
fn a_claude_message_split_across_lines_counts_once() {
    let text = [
        claude_line("m1", 2, 40, 100, 10),
        claude_line("m1", 2, 40, 100, 10),
        claude_line("m2", 3, 5, 200, 0),
    ]
    .join("\n");
    let (tally, state) = count_tokens(&text, ReadState::default());
    assert_eq!(
        tally.0,
        vec![ModelTokens {
            model: "claude".into(),
            speed: "standard".into(),
            count: TokenCount {
                input: 5,
                output: 45,
                cache_read: 300,
                cache_write: 10
            }
        }]
    );
    assert_eq!(state.mark, "m2");
}

#[test]
fn a_claude_message_counted_before_the_last_read_is_not_counted_again() {
    let text = [
        claude_line("m2", 3, 5, 200, 0),
        claude_line("m3", 1, 1, 0, 0),
    ]
    .join("\n");
    let state = ReadState {
        mark: "m2".into(),
        ..ReadState::default()
    };
    let (tally, _) = count_tokens(&text, state);
    assert_eq!(tally.0[0].count.output, 1);
}
