use serde_json::json;
use sikemux_view::chat::{
    ChatActivity, ChatChange, ChatView, DecidedLine, DiffLine, DiffSummary, EndedTask, OutputImage,
    OutputSummary, PageRef, PlanEntry, PlanPriority, PlanStatus, RowMeta, SentChip, SentChipKind,
    StopReason, ToolCall, ToolFamily, ToolIntent, ToolOutput, ToolStatus, WakeCauseKind, WakeEntry,
};

use super::*;

const ROOT: &str = "session-1";

struct Chat {
    fold: Fold,
    index: u64,
    at: u64,
}

impl Chat {
    fn new() -> Self {
        Self {
            fold: Fold::new(PermissionMode::WorkspaceWrite),
            index: 0,
            at: 1_000,
        }
    }

    fn running() -> Self {
        let mut chat = Self::new();
        chat.turn_started();
        chat
    }

    fn at(&mut self, at: u64) -> &mut Self {
        self.at = at;
        self
    }

    fn event(&mut self, kind: ChatEventKind, payload: Value) -> &mut Self {
        self.fold.apply(self.index, kind, &payload, self.at);
        self.index += 1;
        self
    }

    fn update(&mut self, update: Value) -> &mut Self {
        self.update_in(ROOT, update)
    }

    fn update_in(&mut self, session: &str, update: Value) -> &mut Self {
        self.event(
            ChatEventKind::SessionUpdate,
            json!({ "sessionId": session, "update": update }),
        )
    }

    fn prompt(&mut self, payload: Value) -> &mut Self {
        self.event(ChatEventKind::Prompt, payload)
    }

    fn turn_started(&mut self) -> &mut Self {
        self.event(ChatEventKind::TurnStarted, json!({}))
    }

    fn turn_completed(&mut self, stop_reason: Option<&str>) -> &mut Self {
        self.event(
            ChatEventKind::TurnCompleted,
            json!({ "stopReason": stop_reason }),
        )
    }

    fn status(&mut self, state: &str) -> &mut Self {
        self.event(ChatEventKind::Status, json!({ "state": state }))
    }

    fn ready(&mut self) -> &mut Self {
        self.event(
            ChatEventKind::Ready,
            json!({ "capabilities": {}, "setup": {} }),
        )
    }

    fn error(&mut self, payload: Value) -> &mut Self {
        self.event(ChatEventKind::Error, payload)
    }

    fn flush(&mut self) -> Vec<ChatChange> {
        self.fold.flush()
    }

    fn view(&mut self) -> ChatView {
        self.flush();
        self.fold.view(false)
    }

    fn rows(&mut self) -> Vec<ChatMessage> {
        self.view().rows
    }

    fn head(&self) -> &ChatHead {
        &self.fold.head
    }

    /// Whether `change` left the chat as it was.
    fn untouched_by(&mut self, change: impl FnOnce(&mut Self)) -> bool {
        self.flush();
        change(self);
        !self.fold.is_dirty()
    }

    /// Whether `change` left every row as it was.
    fn rows_untouched_by(&mut self, change: impl FnOnce(&mut Self)) -> bool {
        self.flush();
        change(self);
        self.flush()
            .iter()
            .all(|change| matches!(change, ChatChange::Head { .. }))
    }
}

fn say(kind: &str, text: &str) -> Value {
    json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } })
}

fn chunk(text: &str, message: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "messageId": message, "content": { "type": "text", "text": text } })
}

fn text(id: &str, text: &str) -> ChatPart {
    ChatPart::Text {
        id: id.into(),
        text: text.into(),
        md: None,
        cut_bytes: None,
    }
}

fn plain(parts: &[ChatPart]) -> Vec<ChatPart> {
    parts
        .iter()
        .cloned()
        .map(|mut part| {
            if let ChatPart::Text { md, .. } | ChatPart::Thought { md, .. } = &mut part {
                *md = None;
            }
            part
        })
        .collect()
}

#[derive(Debug)]
struct Tool {
    tool: ToolCall,
    diff: Option<DiffSummary>,
    output: Option<OutputSummary>,
    page: Option<PageRef>,
    failure: Option<String>,
    started_at: Option<u64>,
    ended_at: Option<u64>,
}

fn tool_of(part: &ChatPart) -> Tool {
    match part {
        ChatPart::Tool {
            tool,
            diff,
            output,
            page,
            failure,
            started_at,
            ended_at,
            ..
        } => Tool {
            tool: tool.clone(),
            diff: diff.clone(),
            output: output.clone(),
            page: page.clone(),
            failure: failure.clone(),
            started_at: *started_at,
            ended_at: *ended_at,
        },
        other => panic!("expected a tool part, got {other:?}"),
    }
}

fn first_tool(chat: &mut Chat) -> Tool {
    tool_of(&chat.rows()[0].parts[0])
}

fn card_of(part: &ChatPart) -> SubagentCard {
    match part {
        ChatPart::Subagent { subagent, .. } => subagent.clone(),
        other => panic!("expected a subagent card, got {other:?}"),
    }
}

fn record(value: Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

mod reducer {
    use super::*;

    #[test]
    fn keeps_a_network_failure_with_what_the_agent_said() {
        let mut chat = Chat::new();
        chat.error(json!({
            "message": "Lost the connection to the model provider",
            "failure": { "kind": "network", "account": null, "details": "API Error: Connection error." },
        }));
        let failure = chat.head().failure.clone().expect("a failure");
        assert_eq!(failure.kind, FailureKind::Network);
        assert_eq!(
            failure.details.as_deref(),
            Some("API Error: Connection error.")
        );
        assert_eq!(failure.account, None);
    }

    fn retry(failure: Value) -> Value {
        let mut said = json!({ "id": "t:retry", "category": "connection", "title": "x" });
        for (key, value) in failure.as_object().expect("an object") {
            said[key] = value.clone();
        }
        json!({
            "sessionUpdate": "session_info_update",
            "_meta": { "jetbrains": { "air": { "version": 1, "sessionFailure": said } } },
        })
    }

    #[test]
    fn holds_the_agents_retries_until_it_streams_again_or_the_turn_ends() {
        let mut idle = Chat::new();
        idle.update(retry(json!({ "severity": "warning", "attempt": 1 })));
        assert_eq!(idle.head().retrying, None);

        let retrying_with = |failure: Value| {
            let mut chat = Chat::running();
            chat.update(retry(failure));
            chat
        };
        let attempt = |attempt: Option<u64>, connection: bool| {
            Some(Retrying {
                attempt,
                connection,
                reason: Some("x".to_owned()),
            })
        };
        assert_eq!(
            retrying_with(json!({ "severity": "warning", "attempt": 2 }))
                .head()
                .retrying,
            attempt(Some(2), true)
        );
        assert_eq!(
            retrying_with(json!({ "severity": "warning" }))
                .head()
                .retrying,
            attempt(None, true)
        );
        assert_eq!(
            retrying_with(json!({ "severity": "error", "attempt": 2 }))
                .head()
                .retrying,
            None
        );
        assert_eq!(
            retrying_with(json!({ "severity": "warning", "attempt": 1, "category": "service" }))
                .head()
                .retrying,
            attempt(Some(1), false)
        );

        let retrying = || retrying_with(json!({ "severity": "warning", "attempt": 2 }));
        let mut titled = retrying();
        titled.update(json!({ "sessionUpdate": "session_info_update", "title": "Fix login" }));
        assert_eq!(titled.head().retrying, attempt(Some(2), true));

        let mut streaming = retrying();
        streaming.update(say("agent_message_chunk", "Back"));
        assert_eq!(streaming.head().retrying, None);
        let mut completed = retrying();
        completed.turn_completed(None);
        assert_eq!(completed.head().retrying, None);
        let mut failed = retrying();
        failed.error(json!({ "message": "Connection error" }));
        assert_eq!(failed.head().retrying, None);
    }

    #[test]
    fn a_chiefs_head_title_is_chief_of_staff_never_its_sessions_title() {
        let mut before = Chat::new();
        before.update(json!({
            "sessionUpdate": "session_info_update",
            "title": "t3code Antigravity gaps"
        }));
        assert_eq!(
            before.head().title.as_deref(),
            Some("t3code Antigravity gaps")
        );
        before.fold.set_chief(true);
        assert_eq!(before.head().title.as_deref(), Some("Chief of staff"));
        before.update(json!({
            "sessionUpdate": "session_info_update",
            "title": "Another session title"
        }));
        assert_eq!(before.head().title.as_deref(), Some("Chief of staff"));
    }

    #[test]
    fn session_info_update_ignores_agent_message_envelopes() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "session_info_update",
            "title": "Fix tab rail bug"
        }));
        chat.update(json!({
            "sessionUpdate": "session_info_update",
            "title": "<agent-message from=\"@Chief\" agent-id=\"agent-1\" cli=\"antigravity\" note=\"...\">"
        }));
        assert_eq!(chat.head().title.as_deref(), Some("Fix tab rail bug"));
    }

    #[test]
    fn rebuilds_from_a_replay_with_streamed_text_joined_the_transcript_a_watching_client_built() {
        let tool = json!({ "sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "Read file", "status": "in_progress" });
        let tool_done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call-1", "status": "completed" });

        let mut watched = Chat::new();
        watched
            .update(say("user_message_chunk", "Look"))
            .turn_started();
        // `Replay::push` reuses the first chunk's event index when joining consecutive text/thought
        // chunks, so watched and replayed streams pass the same event index for later splits.
        let thought_idx = watched.index;
        watched.fold.apply(
            thought_idx,
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": ROOT, "update": say("agent_thought_chunk", "Hm") }),
            watched.at,
        );
        watched.fold.apply(
            thought_idx,
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": ROOT, "update": say("agent_thought_chunk", "m.") }),
            watched.at,
        );
        watched.index += 1;
        let text_idx = watched.index;
        watched.fold.apply(
            text_idx,
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": ROOT, "update": say("agent_message_chunk", "Rea") }),
            watched.at,
        );
        watched.fold.apply(
            text_idx,
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": ROOT, "update": say("agent_message_chunk", "ding.") }),
            watched.at,
        );
        watched.index += 1;
        watched.update(tool.clone()).update(tool_done.clone());
        let done_idx = watched.index;
        watched.fold.apply(
            done_idx,
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": ROOT, "update": say("agent_message_chunk", "Do") }),
            watched.at,
        );
        watched.fold.apply(
            done_idx,
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": ROOT, "update": say("agent_message_chunk", "ne.") }),
            watched.at,
        );
        watched.index += 1;
        watched.turn_completed(Some("end_turn"));

        let mut replayed = Chat::new();
        replayed
            .update(say("user_message_chunk", "Look"))
            .turn_started()
            .update(say("agent_thought_chunk", "Hmm."))
            .update(say("agent_message_chunk", "Reading."))
            .update(tool)
            .update(tool_done)
            .update(say("agent_message_chunk", "Done."))
            .turn_completed(Some("end_turn"));

        assert_eq!(replayed.rows(), watched.rows());
        assert!(!replayed.head().running);
    }

    #[test]
    fn keeps_the_context_window_the_agent_reports_and_ignores_a_malformed_one() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "usage_update",
            "used": 84_000,
            "size": 200_000,
            "cost": { "amount": 1.25, "currency": "USD" },
        }));
        assert_eq!(
            chat.head().usage,
            Some(ContextUsage {
                used: 84_000.0,
                size: 200_000.0,
                compact_at: None,
                cost: Some(UsageCost {
                    amount: 1.25,
                    currency: "USD".into()
                }),
            })
        );

        chat.update(json!({ "sessionUpdate": "usage_update", "used": 90_000, "size": 272_000 }));
        let codex = Some(ContextUsage {
            used: 90_000.0,
            size: 272_000.0,
            compact_at: None,
            cost: None,
        });
        assert_eq!(chat.head().usage, codex);

        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "usage_update", "used": 1, "size": 0 }));
        }));
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "usage_update", "used": "lots", "size": 10 }));
        }));
        assert_eq!(chat.head().usage, codex);
    }

    #[test]
    fn merges_streamed_text_chunks_by_acp_message_id() {
        let mut chat = Chat::new();
        chat.update(chunk("Hello", "message-1"))
            .update(chunk(" world", "message-1"));
        let rows = chat.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(plain(&rows[0].parts), vec![text("m0.0", "Hello world")]);
    }

    #[test]
    fn keeps_consecutive_chunks_without_message_ids_in_one_message() {
        let mut chat = Chat::new();
        chat.update(say("agent_message_chunk", "one"))
            .update(say("agent_message_chunk", " two"));
        let rows = chat.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(plain(&rows[0].parts), vec![text("m0.0", "one two")]);
    }

    #[test]
    fn suppresses_the_agents_echo_of_a_prompt_a_person_sent() {
        let mut chat = Chat::new();
        chat.prompt(json!({ "text": "Check this", "paths": ["/tmp/example.ts"] }))
            .update(json!({
                "sessionUpdate": "user_message_chunk",
                "messageId": "remote-user-1",
                "content": { "type": "text", "text": "Check this" },
            }))
            .update(chunk("Done", "remote-agent-1"));
        let rows = chat.rows();
        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            vec![ChatRole::User, ChatRole::Assistant]
        );
        assert_eq!(rows[0].attachments, vec!["/tmp/example.ts".to_owned()]);
    }

    #[test]
    fn activity_follows_the_call_in_the_same_flush() {
        let mut chat = Chat::running();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Terminal", "kind": "execute", "status": "pending" }));
        chat.flush();
        assert!(matches!(
            chat.head().activity,
            Some(ChatActivity::Call { .. })
        ));
        chat.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }));
        chat.flush();
        assert_eq!(chat.head().activity, Some(ChatActivity::Thinking));
    }

    #[test]
    fn activity_shows_waiting_subagent_after_parent_answer_until_subagent_finishes() {
        let mut chat = Chat::running();
        chat.update(json!({
            "sessionUpdate": "subagent_spawned",
            "subagentSessionId": "sub-1",
            "name": "Progress Calculation Researcher",
            "task": "Verify coverage calculation"
        }));
        chat.flush();
        assert_eq!(
            chat.head().activity,
            Some(ChatActivity::Subagent {
                name: "Progress Calculation Researcher".into(),
                count: 1,
            })
        );

        chat.update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "m-thought",
            "content": { "type": "text", "text": "Checking live records" }
        }));
        chat.flush();
        assert_eq!(chat.head().activity, Some(ChatActivity::Thinking));

        chat.update(chunk("Yes, it's accurate — no bug.", "m-answer"));
        chat.flush();
        assert_eq!(
            chat.head().activity,
            Some(ChatActivity::Subagent {
                name: "Progress Calculation Researcher".into(),
                count: 1,
            })
        );

        chat.update(json!({
            "sessionUpdate": "subagent_state_update",
            "subagentSessionId": "sub-1",
            "state": "completed"
        }));
        chat.flush();
        assert_eq!(chat.head().activity, Some(ChatActivity::Thinking));
    }

    #[test]
    fn a_catch_up_after_the_turn_clears_what_the_agent_was_doing() {
        let mut chat = Chat::new();
        chat.ready()
            .prompt(json!({ "text": "Run it" }))
            .turn_started();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Terminal", "kind": "execute", "status": "pending" }));
        chat.flush();
        chat.fold.number(5);
        chat.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }))
            .turn_completed(Some("end_turn"));
        chat.flush();
        let missed = chat.fold.catch_up(4).expect("still holds what it missed");
        let ChatChange::Head { set, .. } = &missed[0] else {
            panic!("a client catching up hears the head first");
        };
        assert_eq!(set.get("activity"), Some(&Value::Null));
    }

    #[test]
    fn merges_tool_updates_into_their_original_call() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Read file", "kind": "read", "status": "pending" }))
            .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed", "rawOutput": { "bytes": 42 } }));
        let part = first_tool(&mut chat);
        assert_eq!(part.tool.tool_call_id, "tool-1");
        assert_eq!(part.tool.title, "Read file");
        assert_eq!(part.tool.status, Some(ToolStatus::Completed));
        assert_eq!(part.output, None);
    }

    #[test]
    fn a_wait_on_a_run_names_it_by_its_label_not_its_id() {
        let id = "96542aa9-2f45-43ec-975c-fb7684434812";
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "start",
            "title": "mcp__sikemux-tools__process_start",
            "status": "completed",
            "rawInput": { "command": "cargo build -p sikemux-core", "label": "core build" },
            "rawOutput": [{ "type": "text", "text": json!({ "executionId": id, "label": "core build" }).to_string() }],
        }))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "wait",
            "title": "mcp__sikemux-tools__events_wait",
            "status": "in_progress",
            "rawInput": { "executionId": id, "until": "Finished" },
        }));
        let wait = tool_of(&chat.rows()[0].parts[1]).tool.row;
        assert_eq!(wait.target, "for core build");
        assert_eq!(wait.detail.as_deref(), Some("until it prints “Finished”"));
    }

    #[test]
    fn waits_on_the_same_thing_back_to_back_share_one_row() {
        let wait = |id: &str, file: &str| {
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "title": "mcp__sikemux-tools__events_wait",
                "status": "in_progress",
                "rawInput": { "file": file, "timeoutMs": 50000 },
            })
        };
        let done = |id: &str| json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" });
        let mut chat = Chat::new();
        chat.at(1_000).update(wait("w1", "/tmp/a.output"));
        chat.at(51_000).update(done("w1"));
        chat.at(52_000).update(wait("w2", "/tmp/a.output"));
        chat.at(102_000).update(done("w2"));
        chat.at(103_000).update(wait("w3", "/tmp/b.output"));
        let parts = chat.rows()[0].parts.clone();
        assert_eq!(parts.len(), 2);
        let joined = tool_of(&parts[0]);
        assert_eq!(joined.tool.row.times, Some(2));
        assert_eq!(
            (joined.started_at, joined.ended_at),
            (Some(1_000), Some(102_000))
        );
        assert_eq!(tool_of(&parts[1]).tool.row.times, None);
    }

    #[test]
    fn a_wait_on_a_background_commands_output_names_the_command() {
        let file = "/private/tmp/claude-501/project/417b64d8/tasks/bjpp32l6o.output";
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "check",
            "title": "Terminal",
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "pnpm check", "description": "Run server checks", "run_in_background": true },
            "rawOutput": format!("Command running in background with ID: bjpp32l6o. Output is being written to: {file}. You will be notified when it completes."),
        }))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "wait",
            "title": "mcp__sikemux-tools__events_wait",
            "status": "in_progress",
            "rawInput": { "file": file, "timeoutMs": 50000 },
        }));
        let wait = tool_of(&chat.rows()[0].parts[1]).tool.row;
        assert_eq!(wait.target, "for Run server checks");
        assert_eq!(wait.detail.as_deref(), Some("until it stops changing"));
    }

    #[test]
    fn reads_a_finished_call_once_and_keeps_only_what_the_transcript_shows() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "Edit file",
            "kind": "edit",
            "status": "in_progress",
            "rawInput": { "file_path": "/repo/notes.md", "old_string": "one\n", "new_string": "two\n" },
        }))
        .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }));
        let part = first_tool(&mut chat);
        assert_eq!(
            part.diff,
            Some(DiffSummary {
                path: "/repo/notes.md".into(),
                adds: 1,
                dels: 1
            })
        );
        assert_eq!(
            part.tool.raw_input,
            Some(
                json!({ "file_path": "/repo/notes.md", "old_string": "one", "new_string": "two" })
            )
        );
        let detail = chat.fold.tool_detail("tool-1").expect("the change it made");
        assert_eq!(detail.diff.map(|diff| diff.lines.len()), Some(2));
    }

    #[test]
    fn keeps_only_short_arguments_of_a_finished_call() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "mcp__sikemux-tools__browser_click",
            "status": "in_progress",
            "rawInput": { "text": "Sign in", "role": "button", "report": "full", "steps": [{ "action": "click" }] },
        }))
        .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }));
        let kept = first_tool(&mut chat).tool.raw_input.expect("its arguments");
        assert_eq!(kept["text"], json!("Sign in"));
        assert_eq!(kept["role"], json!("button"));
        assert_eq!(kept["steps"], json!(1));
    }

    #[test]
    fn keeps_the_first_line_of_another_servers_arguments() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "mcp__linear__create_issue",
            "status": "in_progress",
            "rawInput": { "title": "Rows use underscores", "body": "long\nbody" },
        }))
        .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }));
        assert_eq!(
            first_tool(&mut chat).tool.raw_input,
            Some(json!({ "title": "Rows use underscores", "body": "long" }))
        );
    }

    #[test]
    fn keeps_a_failed_calls_message_and_drops_the_output_it_came_from() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-2", "title": "Write notes.md", "kind": "edit", "status": "in_progress" }))
            .update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tool-2",
                "status": "failed",
                "rawOutput": { "stderr": "  permission denied  " },
            }));
        let part = first_tool(&mut chat);
        assert_eq!(part.failure.as_deref(), Some("permission denied"));
        assert_eq!(part.output, None);
    }

    #[test]
    fn keeps_what_a_finished_command_printed_and_codexs_exit_code_with_it() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-3",
            "title": "pnpm vitest run",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "pnpm vitest run", "description": "Run the tests" },
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool-3",
            "status": "failed",
            "rawOutput": { "formatted_output": " Tests  2 failed | 40 passed\n", "exit_code": 1 },
        }));
        let part = first_tool(&mut chat);
        assert_eq!(
            part.output,
            Some(OutputSummary {
                lines: 1,
                cut: false,
                exit_code: Some(1),
                image: false
            })
        );
        assert_eq!(part.failure, None);
        assert_eq!(part.tool.description.as_deref(), Some("Run the tests"));
        assert_eq!(
            chat.fold
                .tool_detail("tool-3")
                .and_then(|detail| detail.output),
            Some(ToolOutput {
                text: " Tests  2 failed | 40 passed".into(),
                cut: false,
                exit_code: Some(1),
                image: None,
                page: None,
            })
        );
    }

    #[test]
    fn keeps_the_page_a_finished_page_show_showed_in_place_of_what_it_printed() {
        let page = json!({ "id": "0123456789abcdef0123456789abcdef", "title": "Revenue" });
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "page-1", "title": "mcp__sikemux-tools__page_show", "status": "in_progress" }))
            .update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "page-1",
                "status": "completed",
                "rawOutput": json!({ "page": page, "note": "shown" }).to_string(),
            }));
        let part = first_tool(&mut chat);
        assert_eq!(
            part.page,
            Some(PageRef {
                id: "0123456789abcdef0123456789abcdef".into(),
                title: "Revenue".into(),
            })
        );
        assert_eq!(part.output, None);
    }

    #[test]
    fn keeps_a_picture_too_big_to_hold_by_name_rather_than_by_its_bytes() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "messageId": "remote-1",
            "content": { "type": "image", "mimeType": "image/png", "data": "A".repeat(3 * 1024 * 1024), "uri": "file:///tmp/shot.png" },
        }));
        match &chat.rows()[0].parts[0] {
            ChatPart::Content {
                content: ContentBlock::Image { data, uri, .. },
                ..
            } => {
                assert!(data.is_none());
                assert_eq!(uri.as_deref(), Some("file:///tmp/shot.png"));
            }
            other => panic!("expected a content part, got {other:?}"),
        }
    }

    #[test]
    fn streams_a_subagent_session_into_its_own_thread() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "subagent-1", "name": "Explore", "task": "Find the ACP adapter" }))
            .update_in("subagent-1", chunk("Looking", "child-1"))
            .update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "subagent-1", "state": "completed" }));
        let view = chat.view();
        assert_eq!(
            card_of(&view.rows[0].parts[0]).state,
            SubagentState::Completed
        );
        let own = &view.subagents["subagent-1"];
        assert_eq!(
            plain(&own[0].parts),
            vec![text(&format!("{}.0", own[0].id), "Looking")]
        );
    }

    #[test]
    fn keeps_subagent_output_out_of_the_parent_transcript() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "subagent-1", "name": "Explore", "task": "" }))
            .update_in("subagent-1", say("agent_message_chunk", "nested"));
        let rows = chat.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].parts.len(), 1);
    }

    #[test]
    fn ignores_a_tool_update_for_a_call_it_never_saw_open() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-9", "status": "in_progress" }));
        assert!(chat.rows().is_empty());
    }

    #[test]
    fn keeps_a_subagents_own_subagents_inside_its_card() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "parent", "name": "Map pipeline", "task": "Map it" }))
            .update_in("parent", json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "child", "name": "Explore", "task": "Read" }))
            .update_in("child", json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Grep", "status": "in_progress" }))
            .update_in("parent", json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "child", "state": "completed" }));
        let view = chat.view();
        assert_eq!(view.rows.len(), 1);
        assert_eq!(card_of(&view.rows[0].parts[0]).session_id, "parent");
        let inner = card_of(&view.subagents["parent"][0].parts[0]);
        assert_eq!(inner.session_id, "child");
        assert_eq!(inner.state, SubagentState::Completed);
        assert!(matches!(
            view.subagents["child"][0].parts[0],
            ChatPart::Tool { .. }
        ));
    }

    #[test]
    fn stops_the_calls_a_finished_turn_left_mid_flight_but_not_its_subagents() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "subagent-1", "name": "Explore", "task": "Look around" }))
            .update_in("subagent-1", json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-2", "title": "Grep", "status": "in_progress" }))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Task", "status": "pending" }))
            .turn_completed(Some("cancelled"));
        let view = chat.view();
        let parts = &view.rows[0].parts;
        assert_eq!(card_of(&parts[0]).state, SubagentState::Running);
        let call = tool_of(&parts[1]);
        assert_eq!(call.tool.status, Some(ToolStatus::Cancelled));
        assert!(call.ended_at.is_some());
        let nested = tool_of(&view.subagents["subagent-1"][0].parts[0]);
        assert_eq!(nested.tool.status, Some(ToolStatus::InProgress));
    }

    #[test]
    fn leaves_a_call_that_already_answered_alone_when_the_turn_ends() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Read file", "status": "completed" }));
        assert!(chat.rows_untouched_by(|chat| {
            chat.turn_completed(None);
        }));
    }

    #[test]
    fn tracks_a_background_task_until_it_reaches_an_end_state() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "async_task_spawned",
            "asyncTaskId": "task-1",
            "name": "pnpm test",
            "taskType": "shell",
            "description": "Run the suite",
            "canStop": true,
        }));
        assert_eq!(
            chat.head().tasks,
            vec![AsyncTask {
                async_task_id: "task-1".into(),
                name: "pnpm test".into(),
                task_type: "shell".into(),
                description: "Run the suite".into(),
                state: TaskState::Running,
                can_stop: true,
                summary: None,
                last_tool_name: None,
                output_file_path: None,
                usage: None,
                owner: None,
                agents: Vec::new(),
            }]
        );
        chat.update(json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": "task-1", "summary": "12 files passed" }));
        assert_eq!(
            chat.head().tasks[0].summary.as_deref(),
            Some("12 files passed")
        );
        chat.update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "task-1", "state": "completed" }));
        assert!(chat.head().tasks.is_empty());
        let rows = chat.rows();
        match rows.last().and_then(|row| row.parts.last()) {
            Some(ChatPart::Tasks { tasks, .. }) => assert_eq!(
                *tasks,
                EndedTasks {
                    tasks: vec![EndedTask {
                        name: "pnpm test".into(),
                        state: NoticeState::Completed,
                        summary: Some("12 files passed".into()),
                        task_type: Some("shell".into()),
                        times: 1,
                    }],
                    done: 1,
                    ..EndedTasks::default()
                }
            ),
            other => panic!("expected the ended tasks, got {other:?}"),
        }
    }

    #[test]
    fn turns_a_background_agents_notification_into_a_notice_never_its_report() {
        let mut chat = Chat::new();
        chat.update(say(
            "user_message_chunk",
            &[
                "<task-notification>\n<task-id>a41</task-id>\n<status>completed</status>",
                "<result>Research is done.\n\n## Blocking bugs\n\n- one\n- two</result>\n</task-notification>",
                "<system-reminder>\nNot user input.\n\nIgnore.\n</system-reminder>",
            ]
            .join("\n"),
        ));
        let rows = chat.rows();
        let ended: Vec<&EndedTask> = rows
            .iter()
            .flat_map(|row| &row.parts)
            .flat_map(|part| match part {
                ChatPart::Tasks { tasks, .. } => &tasks.tasks,
                other => panic!("expected only the ended tasks, got {other:?}"),
            })
            .collect();
        assert_eq!(
            ended,
            vec![&EndedTask {
                name: "Background task".into(),
                state: NoticeState::Completed,
                summary: None,
                task_type: None,
                times: 1,
            }]
        );
        assert!(rows.iter().all(|row| row.role != ChatRole::User));
    }

    #[test]
    fn keeps_pasted_markup_with_paragraphs_that_the_harness_did_not_write() {
        let mut chat = Chat::new();
        chat.update(say(
            "user_message_chunk",
            "<div>\n\nwhy is this blank\n</div>",
        ));
        assert_eq!(chat.rows().len(), 1);
    }

    #[test]
    fn keeps_claudes_interrupt_marker_out_of_the_transcript() {
        let mut chat = Chat::new();
        for marker in [
            "[Request interrupted by user]",
            "[Request interrupted by user for tool use]",
        ] {
            chat.update(say("user_message_chunk", marker));
        }
        assert!(chat.rows().is_empty());
    }

    #[test]
    fn keeps_a_message_that_only_mentions_a_tag() {
        let mut chat = Chat::new();
        chat.update(say(
            "user_message_chunk",
            "why does <b>bold</b> render oddly",
        ));
        let rows = chat.rows();
        assert_eq!(
            plain(&rows.last().expect("a row").parts),
            vec![text("m0.0", "why does <b>bold</b> render oddly")]
        );
    }

    #[test]
    fn drops_background_tasks_when_the_session_stops() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "task-1", "name": "pnpm test", "canStop": true }))
            .status("stopped");
        assert!(chat.head().tasks.is_empty());
    }

    #[test]
    fn does_not_mistake_history_replayed_after_the_session_is_ready_for_a_turn() {
        let mut chat = Chat::new();
        chat.ready()
            .update(say("user_message_chunk", "Run the pre-push checks"))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "pnpm check", "status": "completed" }))
            .update(say("agent_message_chunk", "All pushed."));
        assert!(!chat.head().running);
    }

    #[test]
    fn leaves_ending_a_turn_to_the_turn_events_not_the_usage_report() {
        let mut chat = Chat::new();
        chat.ready().turn_started().update(json!({
            "sessionUpdate": "usage_update",
            "used": 1,
            "size": 10,
            "_meta": { "_claude/origin": { "kind": "task-notification" } },
        }));
        assert!(chat.head().running);
        assert_eq!(
            chat.head().usage,
            Some(ContextUsage {
                used: 1.0,
                size: 10.0,
                compact_at: None,
                cost: None
            })
        );
    }

    #[test]
    fn replaces_slash_commands_when_the_agent_sends_a_new_list() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [
                { "name": "compact", "description": "Compact context", "input": { "hint": "focus" } },
                { "name": "help", "description": "Show help" },
                { "broken": true },
            ],
        }));
        assert_eq!(
            chat.head().commands,
            vec![
                ChatCommandInfo {
                    name: "compact".into(),
                    description: "Compact context".into(),
                    hint: Some("focus".into()),
                },
                ChatCommandInfo {
                    name: "help".into(),
                    description: "Show help".into(),
                    hint: None,
                },
            ]
        );
    }

    fn ask(request: &str, title: &str) -> Value {
        json!({
            "requestId": request,
            "sessionId": ROOT,
            "toolCall": { "toolCallId": "t1", "title": title },
            "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }],
        })
    }

    #[test]
    fn keeps_independent_permission_requests_until_each_reply_completes() {
        let mut chat = Chat::new();
        chat.event(
            ChatEventKind::PermissionRequest,
            ask("permission-1", "Run tests"),
        );
        assert_eq!(
            chat.head().permissions,
            vec![PermissionAsk {
                request_id: "permission-1".into(),
                session_id: ROOT.into(),
                tool_call: ToolCall {
                    tool_call_id: "t1".into(),
                    title: "Run tests".into(),
                    ..ToolCall::default()
                }
                .with_row(),
                diff: None,
                options: vec![PermissionOption {
                    option_id: "allow".into(),
                    name: "Allow".into(),
                    kind: PermissionKind::AllowOnce,
                }],
            }]
        );
        chat.fold.forget_permission("permission-1");
        assert!(chat.head().permissions.is_empty());
    }

    #[test]
    fn splits_a_message_into_text_thought_and_content_parts_as_the_kind_changes() {
        let image = json!({ "type": "image", "mimeType": "image/png", "data": "AAAA" });
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": "Thinking" } }))
            .update(json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": " harder" } }))
            .update(chunk("Answer", "m1"))
            .update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": image }))
            .update(chunk("After", "m1"));
        let rows = chat.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            plain(&rows[0].parts),
            vec![
                ChatPart::Thought {
                    id: "m0.0".into(),
                    text: "Thinking harder".into(),
                    md: None,
                    cut_bytes: None,
                },
                text("m0.1", "Answer"),
                ChatPart::Content {
                    id: "m0.2".into(),
                    content: ContentBlock::read(&image)
                },
                text("m0.3", "After"),
            ]
        );
    }

    #[test]
    fn opens_a_message_with_a_picture_and_keeps_a_small_ones_bytes() {
        let image = json!({ "type": "image", "mimeType": "image/png", "data": "AAAA" });
        let mut chat = Chat::new();
        chat.update(
            json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": image }),
        );
        assert_eq!(
            chat.rows()[0].parts,
            vec![ChatPart::Content {
                id: "m0.0".into(),
                content: ContentBlock::read(&image)
            }]
        );
    }

    #[test]
    fn drops_a_chunk_that_carries_no_content_block() {
        let mut chat = Chat::new();
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1" }));
        }));
        assert!(chat.untouched_by(|chat| {
            chat.update(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "no type" } }),
            );
        }));
        assert!(chat.rows().is_empty());
    }

    #[test]
    fn starts_a_new_assistant_message_after_the_users_own_prompt_rather_than_extending_it() {
        let mut chat = Chat::new();
        chat.prompt(json!({ "text": "Hi", "paths": [] }))
            .update(say("agent_message_chunk", "Hello"))
            .update(say("agent_message_chunk", " there"));
        let rows = chat.rows();
        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            vec![ChatRole::User, ChatRole::Assistant]
        );
        assert_eq!(plain(&rows[1].parts), vec![text("m1.0", "Hello there")]);
    }

    #[test]
    fn times_only_the_answer_to_a_turn_it_watched_run() {
        let mut watched = Chat::running();
        watched.at(1_000).update(chunk("Hel", "m1"));
        watched.at(1_500).update(chunk("lo", "m1"));
        let stream = watched.fold.main.rows[0].stream.expect("timed");
        assert_eq!(stream.totals(), (5, 500));

        let mut replayed = Chat::new();
        replayed.update(chunk("Hello", "m1"));
        assert!(replayed.fold.main.rows[0].stream.is_none());
    }

    #[test]
    fn drops_a_user_chunk_that_is_blank_or_a_lone_harness_tag() {
        let mut chat = Chat::new();
        chat.update(say("user_message_chunk", "   \n"))
            .update(say(
                "user_message_chunk",
                "<ide_opened_file>src/a.ts</ide_opened_file>",
            ))
            .update(say(
                "user_message_chunk",
                "<command-name>/clear</command-name>\n<command-args></command-args>",
            ));
        assert!(chat.rows().is_empty());
    }

    #[test]
    fn keeps_a_user_message_whose_harness_tag_is_never_closed() {
        let mut chat = Chat::new();
        chat.update(say("user_message_chunk", "<system-reminder> left open"));
        assert_eq!(chat.rows().len(), 1);
    }

    #[test]
    fn replaces_a_call_the_agent_announces_again_instead_of_merging_into_it() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "Read a.ts",
            "kind": "read",
            "status": "pending",
            "locations": [{ "path": "/a.ts" }],
        }))
        .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Read b.ts", "status": "in_progress" }));
        let rows = chat.rows();
        assert_eq!(rows[0].parts.len(), 1);
        assert_eq!(
            tool_of(&rows[0].parts[0]).tool,
            ToolCall {
                tool_call_id: "tool-1".into(),
                title: "Read b.ts".into(),
                status: Some(ToolStatus::InProgress),
                ..ToolCall::default()
            }
            .with_row()
        );
    }

    #[test]
    fn keeps_a_calls_title_when_an_update_sends_an_empty_one_and_stays_open_while_it_runs() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Run tests", "status": "pending" }))
            .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "title": "", "status": "in_progress" }));
        let part = first_tool(&mut chat);
        assert_eq!(part.tool.title, "Run tests");
        assert_eq!(part.tool.status, Some(ToolStatus::InProgress));
        assert_eq!(part.ended_at, None);
        assert!(part.started_at.is_some());
    }

    #[test]
    fn keeps_a_finished_calls_end_time_and_drops_payloads_a_late_update_sends() {
        let mut chat = Chat::new();
        chat.at(2_000)
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Grep", "status": "in_progress" }))
            .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }));
        chat.at(9_000).update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool-1",
            "status": "failed",
            "rawOutput": { "stderr": "late" },
        }));
        let part = first_tool(&mut chat);
        assert_eq!(part.ended_at, Some(2_000));
        assert_eq!(part.tool.status, Some(ToolStatus::Failed));
        assert_eq!(part.failure, None);
    }

    #[test]
    fn settles_a_call_first_seen_already_finished_without_timing_it() {
        let mut chat = Chat::new();
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "Grep",
            "status": "failed",
            "rawOutput": { "stderr": "boom" },
        }));
        let part = first_tool(&mut chat);
        assert_eq!(part.started_at, None);
        assert_eq!(part.failure.as_deref(), Some("boom"));
    }

    #[test]
    fn ignores_a_call_with_no_title_or_no_id() {
        let mut chat = Chat::new();
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1" }));
        }));
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "tool_call_update", "status": "completed" }));
        }));
    }

    #[test]
    fn cancels_a_call_that_never_reported_a_status_when_the_turn_ends() {
        let mut chat = Chat::new();
        chat.update(
            json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Grep" }),
        )
        .turn_completed(None);
        assert_eq!(
            first_tool(&mut chat).tool.status,
            Some(ToolStatus::Cancelled)
        );
        assert_eq!(chat.head().stop_reason, None);
    }

    #[test]
    fn leaves_a_finished_subagent_and_plain_text_alone_when_the_turn_ends() {
        let mut chat = Chat::new();
        chat.update(say("agent_message_chunk", "Sending an agent"))
            .update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }))
            .update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-1", "state": "completed" }));
        assert!(chat.rows_untouched_by(|chat| {
            chat.turn_completed(Some("end_turn"));
        }));
        assert_eq!(chat.head().stop_reason, Some(StopReason::EndTurn));
    }

    #[test]
    fn cancels_a_finished_subagents_call_that_was_still_running() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }))
            .update_in("sub-1", json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Grep", "status": "in_progress" }))
            .update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-1", "state": "completed" }))
            .turn_completed(None);
        let view = chat.view();
        assert_eq!(
            card_of(&view.rows[0].parts[0]).state,
            SubagentState::Completed
        );
        let inner = tool_of(&view.subagents["sub-1"][0].parts[0]);
        assert_eq!(inner.tool.status, Some(ToolStatus::Cancelled));
    }

    #[test]
    fn names_an_unnamed_subagent_and_spawns_each_session_once() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }));
        let card = card_of(&chat.rows()[0].parts[0]);
        assert_eq!(
            (card.name.as_str(), card.task.as_str(), card.state),
            ("Subagent", "", SubagentState::Running)
        );
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1", "name": "Other" }));
        }));
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "subagent_spawned" }));
        }));
    }

    #[test]
    fn re_spawning_a_completed_subagent_wakes_its_card_back_to_running() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1", "name": "Option A", "task": "Round 1" }))
            .update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-1", "state": "completed" }));
        assert!(chat.head().running_subagents.is_empty());

        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1", "name": "Option A", "task": "Round 3", "canStop": true }))
            .update_in("sub-1", json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read", "status": "pending" }))
            .update_in("sub-1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
        let view = chat.view();
        assert_eq!(view.rows.len(), 1);
        let card = card_of(&view.rows[0].parts[0]);
        assert_eq!(card.state, SubagentState::Running);
        assert!(card.can_stop);
        assert_eq!(card.calls, 1);
        assert_eq!(chat.head().running_subagents.len(), 1);
        assert_eq!(chat.head().running_subagents[0].session_id, "sub-1");
    }

    #[test]
    fn ignores_a_subagent_state_it_does_not_know_or_for_a_session_it_never_saw() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }));
        for update in [
            json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-1", "state": "exploded" }),
            json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-9", "state": "completed" }),
            json!({ "sessionUpdate": "subagent_state_update", "state": "completed" }),
        ] {
            assert!(chat.untouched_by(|chat| {
                chat.update(update);
            }));
        }
    }

    #[test]
    fn gives_an_unnamed_background_task_defaults_and_starts_each_task_once() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "task-1" }));
        assert_eq!(
            chat.head().tasks,
            vec![AsyncTask {
                async_task_id: "task-1".into(),
                name: "Background task".into(),
                task_type: String::new(),
                description: String::new(),
                state: TaskState::Running,
                can_stop: false,
                summary: None,
                last_tool_name: None,
                output_file_path: None,
                usage: None,
                owner: None,
                agents: Vec::new(),
            }]
        );
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "task-1" }));
        }));
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "async_task_spawned" }));
        }));
    }

    #[test]
    fn updates_a_paused_tasks_details_and_ignores_progress_for_an_unknown_task() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "task-1", "name": "Explore" }))
            .update(json!({
                "sessionUpdate": "async_task_state_update",
                "asyncTaskId": "task-1",
                "state": "paused",
                "description": "Searching",
                "lastToolName": "Grep",
                "outputFilePath": "/tmp/out.log",
                "usage": { "totalTokens": 10, "toolUses": 2, "durationMs": 300 },
            }));
        let paused = chat.head().tasks[0].clone();
        assert_eq!(paused.state, TaskState::Paused);
        assert_eq!(paused.description, "Searching");
        assert_eq!(paused.last_tool_name.as_deref(), Some("Grep"));
        assert_eq!(paused.output_file_path.as_deref(), Some("/tmp/out.log"));
        assert_eq!(
            paused.usage,
            Some(TaskUsage {
                total_tokens: 10,
                tool_uses: 2,
                duration_ms: 300
            })
        );

        chat.update(json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": "task-1", "state": "bogus" }));
        assert_eq!(chat.head().tasks[0], paused);
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": "task-9", "summary": "x" }));
        }));
    }

    #[test]
    fn folds_the_tasks_that_end_in_one_turn_into_one_line_between_its_calls() {
        let mut chat = Chat::new();
        chat.prompt(json!({ "text": "capture" })).turn_started();
        for (id, name, kind) in [
            ("b1", "Capture screens", "shell"),
            ("m1", "Watch failures", "monitor"),
            ("m2", "Watch failures", "monitor"),
        ] {
            chat.update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": id, "name": name, "taskType": kind }));
        }
        chat.update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "b1", "state": "completed" }))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "Read file", "status": "completed" }))
            .update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "m1", "state": "stopped" }))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "call-2", "title": "Read file", "status": "completed" }))
            .update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "m2", "state": "stopped" }));
        let rows = chat.rows();
        let lines: Vec<&EndedTasks> = rows
            .iter()
            .flat_map(|row| &row.parts)
            .filter_map(|part| match part {
                ChatPart::Tasks { tasks, .. } => Some(tasks),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 1);
        let watch = &lines[0].tasks[1];
        assert_eq!((watch.name.as_str(), watch.times), ("Watch failures", 2));
        assert_eq!(
            (lines[0].done, lines[0].stopped, lines[0].watches_stopped),
            (1, 2, 2)
        );
    }

    #[test]
    fn writes_a_notice_without_a_summary_when_a_stopped_task_never_gave_one() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "task-1", "name": "Build" }))
            .update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "task-1", "state": "stopped" }));
        assert!(chat.head().tasks.is_empty());
        match &chat.rows()[0].parts[0] {
            ChatPart::Tasks { tasks, .. } => assert_eq!(
                tasks.tasks,
                vec![EndedTask {
                    name: "Build".into(),
                    state: NoticeState::Stopped,
                    summary: None,
                    task_type: None,
                    times: 1,
                }]
            ),
            other => panic!("expected the ended tasks, got {other:?}"),
        }
    }

    #[test]
    fn shows_the_agents_notices_apart_from_its_own_word_on_a_stopped_task() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "notice", "severity": "warning", "title": "Fast mode turned off", "description": "Usage limit." }));
        match &chat.rows()[0].parts[0] {
            ChatPart::AgentNotice { notice, .. } => assert_eq!(
                *notice,
                AgentNotice {
                    severity: NoticeSeverity::Warning,
                    title: "Fast mode turned off".into(),
                    description: Some("Usage limit.".into()),
                    goal: None,
                    rule: None,
                    overruled: None,
                    week: None,
                    rule_change: None,
                    decided: None,
                    closed_card: None,
                    sign_in: None,
                }
            ),
            other => panic!("expected an agent notice, got {other:?}"),
        }
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "notice", "severity": "info", "title": "Task stopped by user", "description": "Build." }));
        }));
    }

    #[test]
    fn keeps_the_plan_title_and_config_the_session_reports() {
        let plan = json!({ "sessionUpdate": "plan", "entries": [{ "content": "Write tests", "status": "pending" }] });
        let mut chat = Chat::new();
        chat.update(plan)
            .update(json!({ "sessionUpdate": "session_info_update", "title": "Coverage work" }))
            .update(json!({ "sessionUpdate": "config_option_update", "configOptions": [{ "id": "model" }] }));
        assert_eq!(
            chat.head().plan,
            Some(vec![PlanEntry {
                content: "Write tests".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::Pending,
            }])
        );
        assert_eq!(chat.head().title.as_deref(), Some("Coverage work"));
        assert_eq!(
            chat.head().setup,
            json!({ "configOptions": [{ "id": "model" }] })
        );
        chat.update(json!({ "sessionUpdate": "session_info_update", "title": null }));
        assert_eq!(chat.head().title.as_deref(), Some("Coverage work"));
    }

    #[test]
    fn clears_slash_commands_when_the_list_is_not_an_array_and_ignores_unknown_updates() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "available_commands_update", "availableCommands": [{ "name": "help", "description": "Help" }] }));
        assert!(chat.untouched_by(|chat| {
            chat.update(json!({ "sessionUpdate": "something_new" }));
        }));
        chat.update(json!({ "sessionUpdate": "available_commands_update" }));
        assert!(chat.head().commands.is_empty());
    }

    #[test]
    fn keeps_a_usage_cost_only_when_both_its_amount_and_currency_make_sense() {
        let usage = |update: Value| {
            let mut chat = Chat::new();
            chat.update(update);
            chat.head().usage.clone()
        };
        let bare = Some(ContextUsage {
            used: 1.0,
            size: 10.0,
            compact_at: None,
            cost: None,
        });
        assert_eq!(
            usage(
                json!({ "sessionUpdate": "usage_update", "used": 1, "size": 10, "cost": { "amount": 2 } })
            ),
            bare
        );
        assert_eq!(
            usage(
                json!({ "sessionUpdate": "usage_update", "used": 1, "size": 10, "cost": { "amount": f64::INFINITY, "currency": "USD" } })
            ),
            bare
        );
        assert_eq!(
            usage(json!({ "sessionUpdate": "usage_update", "used": f64::NAN, "size": 10 })),
            None
        );
    }

    fn busy() -> Chat {
        let mut chat = Chat::running();
        chat.event(
            ChatEventKind::PermissionRequest,
            json!({ "requestId": "p1", "sessionId": ROOT, "toolCall": { "toolCallId": "t1", "title": "Run" }, "options": [] }),
        )
        .update(json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "task-1" }))
        .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "status": "in_progress" }));
        chat
    }

    #[test]
    fn keeps_a_running_turn_through_a_starting_status_but_ends_it_on_an_error() {
        let mut starting = busy();
        starting.fold.head.error = Some("old".into());
        starting.status("starting");
        assert_eq!(starting.head().connection, ChatConnection::Starting);
        assert!(starting.head().running);
        assert_eq!(starting.head().error, None);
        assert_eq!(starting.head().permissions.len(), 1);
        assert_eq!(starting.head().tasks.len(), 1);
        assert_eq!(
            first_tool(&mut starting).tool.status,
            Some(ToolStatus::InProgress)
        );

        let mut failed = busy();
        failed.fold.head.error = Some("crashed".into());
        failed.status("error");
        assert_eq!(failed.head().connection, ChatConnection::Error);
        assert!(!failed.head().running);
        assert_eq!(failed.head().error.as_deref(), Some("crashed"));
        assert!(failed.head().permissions.is_empty());
        assert!(failed.head().tasks.is_empty());
        assert_eq!(
            first_tool(&mut failed).tool.status,
            Some(ToolStatus::Cancelled)
        );

        let mut errored = busy();
        errored.error(json!({ "message": "boom" }));
        assert_eq!(errored.head().connection, ChatConnection::Error);
    }

    #[test]
    fn keeps_a_ready_connection_ready_when_a_prompt_fails() {
        let mut chat = Chat::new();
        chat.ready()
            .turn_started()
            .error(json!({ "message": "rate limited" }));
        assert_eq!(chat.head().connection, ChatConnection::Ready);
        assert!(!chat.head().running);
        assert_eq!(chat.head().error.as_deref(), Some("rate limited"));
    }

    #[test]
    fn sends_a_prompt_of_only_attachments_as_a_message_without_text() {
        let mut sent = Chat::new();
        sent.at(5_000)
            .prompt(json!({ "text": "  ", "paths": ["/tmp/shot.png"] }));
        let message = &sent.rows()[0];
        assert_eq!(message.role, ChatRole::User);
        assert!(message.parts.is_empty());
        assert_eq!(message.attachments, ["/tmp/shot.png"]);
        assert_eq!(message.sent_at, Some(5_000));
        let mut plain = Chat::new();
        plain.prompt(json!({ "text": "Hi", "paths": [] }));
        assert!(plain.rows()[0].attachments.is_empty());
    }

    #[test]
    fn replaces_a_pending_permission_request_that_is_asked_again() {
        let mut chat = Chat::new();
        chat.event(ChatEventKind::PermissionRequest, ask("p1", "Run"))
            .event(ChatEventKind::PermissionRequest, ask("p1", "Run again"));
        let permissions = &chat.head().permissions;
        assert_eq!(permissions.len(), 1);
        assert_eq!(permissions[0].tool_call.title, "Run again");
    }

    #[test]
    fn keeps_a_subagent_going_after_the_turn_that_started_it_ends() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }))
            .update_in("sub-1", json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Grep", "status": "in_progress" }));
        assert!(chat.rows_untouched_by(|chat| {
            chat.turn_completed(Some("end_turn"));
        }));
        assert_eq!(chat.head().running_subagents.len(), 1);

        chat.update_in("sub-1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed" }))
            .update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-1", "state": "completed" }));
        assert!(chat.head().running_subagents.is_empty());
    }

    #[test]
    fn leaves_ending_a_subagent_to_the_host_when_its_agent_goes_away_or_starts_again() {
        let ended = || {
            let mut chat = Chat::new();
            chat.update(
                json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }),
            )
            .update_in("sub-1", say("agent_message_chunk", "Looking"))
            .turn_completed(Some("end_turn"));
            chat
        };
        for state in ["stopped", "error", "starting"] {
            let mut chat = ended();
            chat.status(state);
            assert_eq!(chat.head().running_subagents.len(), 1, "after {state}");
        }
        let mut gone = ended();
        gone.update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "sub-1", "state": "disconnected" }));
        assert!(gone.head().running_subagents.is_empty());
    }

    #[test]
    fn keeps_a_subagents_transcript_as_is_when_its_session_sends_an_update_it_cannot_place() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "sub-1" }));
        let spawned = chat.rows()[0].parts.clone();
        chat.update_in("sub-1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-9", "status": "completed" }));
        let view = chat.view();
        assert_eq!(view.rows[0].parts, spawned);
        assert!(view.subagents["sub-1"].is_empty());
    }

    #[test]
    fn says_in_the_transcript_which_account_the_chat_moved_to_and_why() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "account_switched", "account": "work", "label": "Work", "from": "Personal", "reason": "limit" }));
        let rows = chat.rows();
        assert_eq!(rows.len(), 1);
        match &rows[0].parts[0] {
            ChatPart::Account { moved, .. } => assert_eq!(
                *moved,
                AccountMove {
                    label: "Work".into(),
                    from: Some("Personal".into()),
                    reason: MoveReason::Limit,
                    placed: None,
                }
            ),
            other => panic!("expected an account move, got {other:?}"),
        }
    }

    #[test]
    fn keeps_why_a_turn_failed_until_the_chat_runs_again() {
        let mut chat = Chat::new();
        chat.ready().error(json!({ "message": "You've hit your limit", "failure": { "kind": "limit", "account": "personal" } }));
        assert_eq!(
            chat.head().failure,
            Some(ChatFailure {
                kind: FailureKind::Limit,
                details: None,
                account: Some("personal".into()),
                resumes_at: None,
                carry_on_with: None,
                verify_at: None,
            })
        );
        chat.status("starting");
        assert_eq!(chat.head().failure, None);
        assert_eq!(chat.head().error, None);
    }

    mod rewinding_to_a_message_the_person_edits {
        use super::*;

        fn answered(chat: &mut Chat, said: &str) {
            chat.turn_started()
                .update_in("s", chunk(said, &format!("a-{said}")));
        }

        fn first_texts(rows: &[ChatMessage]) -> Vec<Option<String>> {
            rows.iter()
                .map(|row| match row.parts.first() {
                    Some(ChatPart::Text { text, .. }) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        }

        #[test]
        fn drops_the_edited_message_and_everything_after_it() {
            let mut chat = Chat::new();
            chat.prompt(json!({ "text": "first", "paths": [], "messageId": "m1" }));
            answered(&mut chat, "one");
            chat.prompt(json!({ "text": "second", "paths": [], "messageId": "m2" }));
            answered(&mut chat, "two");
            let rows = chat.rows();
            assert_eq!(
                rows.iter()
                    .map(|row| row.prompt_id.as_deref())
                    .collect::<Vec<_>>(),
                vec![Some("m1"), None, Some("m2"), None]
            );

            chat.fold.rewind("m2");
            let changes = chat.flush();
            assert!(changes.contains(&ChatChange::Drop {
                from: rows[2].id.clone()
            }));
            assert_eq!(
                first_texts(&chat.rows()),
                vec![Some("first".into()), Some("one".into())]
            );
        }

        #[test]
        fn drops_a_replayed_message_another_device_edited() {
            let mut chat = Chat::new();
            chat.update_in(
                "s",
                json!({ "sessionUpdate": "user_message_chunk", "messageId": "u1", "content": { "type": "text", "text": "hello" } }),
            );
            answered(&mut chat, "hi");
            assert_eq!(chat.rows()[0].prompt_id.as_deref(), Some("u1"));
            chat.update_in(
                "s",
                json!({ "sessionUpdate": "message_rewound", "messageId": "u1" }),
            );
            assert!(chat.rows().is_empty());
        }

        #[test]
        fn leaves_the_transcript_alone_for_a_message_it_does_not_have() {
            let mut chat = Chat::new();
            chat.prompt(json!({ "text": "first", "paths": [], "messageId": "m1" }));
            let before = chat.rows();
            assert!(chat.rows_untouched_by(|chat| chat.fold.rewind("gone")));
            assert_eq!(chat.rows(), before);
        }
    }
}

mod acp_events {
    use super::*;

    #[test]
    fn reads_any_other_status_as_still_connecting() {
        for payload in [json!({ "state": "warming" }), json!({})] {
            let mut chat = Chat::new();
            chat.event(ChatEventKind::Status, payload);
            assert_eq!(chat.head().connection, ChatConnection::Connecting);
        }
    }

    fn valid() -> Value {
        json!({
            "requestId": "r1",
            "sessionId": "s1",
            "toolCall": { "toolCallId": "t1", "title": "Run cargo test", "kind": "execute" },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
            ],
        })
    }

    fn asked(payload: Value) -> Vec<PermissionAsk> {
        let mut chat = Chat::new();
        chat.event(ChatEventKind::PermissionRequest, payload);
        chat.head().permissions.clone()
    }

    fn with(field: &str, value: Value) -> Value {
        let mut payload = valid();
        payload[field] = value;
        payload
    }

    fn option(id: &str, name: &str, kind: &str) -> PermissionOption {
        PermissionOption {
            option_id: id.into(),
            name: name.into(),
            kind: serde_json::from_value(json!(kind)).unwrap(),
        }
    }

    #[test]
    fn reads_a_well_formed_permission_request() {
        assert_eq!(
            asked(valid()),
            vec![PermissionAsk {
                request_id: "r1".into(),
                session_id: "s1".into(),
                tool_call: ToolCall {
                    tool_call_id: "t1".into(),
                    title: "Run cargo test".into(),
                    kind: Some("execute".into()),
                    ..ToolCall::default()
                }
                .with_row(),
                diff: None,
                options: vec![
                    option("allow", "Allow", "allow_once"),
                    option("reject", "Reject", "reject_once")
                ],
            }]
        );
    }

    #[test]
    fn names_an_untitled_tool_call() {
        assert_eq!(
            asked(with("toolCall", json!({ "toolCallId": "t1" })))[0]
                .tool_call
                .title,
            "Agent tool"
        );
    }

    #[test]
    fn drops_options_that_are_missing_a_field() {
        let options = json!([{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }, { "optionId": "half", "name": "Half" }, "junk", null]);
        assert_eq!(
            asked(with("options", options))[0].options,
            vec![option("allow", "Allow", "allow_once")]
        );
    }

    #[test]
    fn refuses_a_request_missing_what_it_needs_to_be_answered() {
        let mut missing = valid();
        missing
            .as_object_mut()
            .expect("an object")
            .remove("requestId");
        assert!(asked(missing).is_empty());
        assert!(asked(with("sessionId", json!(7))).is_empty());
        assert!(asked(with("toolCall", Value::Null)).is_empty());
        assert!(asked(with("toolCall", json!({ "title": "no id" }))).is_empty());
        assert!(asked(with("options", json!("allow"))).is_empty());
    }

    #[test]
    fn shows_a_prompt_from_another_device_the_way_a_typed_one_shows() {
        let mut chat = Chat::new();
        chat.prompt(json!({ "text": "fix the test", "paths": ["/tmp/a.ts", 3] }));
        let rows = chat.rows();
        assert_eq!(rows[0].role, ChatRole::User);
        assert_eq!(plain(&rows[0].parts), vec![text("m0.0", "fix the test")]);
        assert_eq!(rows[0].attachments, vec!["/tmp/a.ts".to_owned()]);
    }

    #[test]
    fn ignores_a_prompt_with_no_text() {
        let mut chat = Chat::new();
        assert!(chat.untouched_by(|chat| {
            chat.prompt(json!({ "paths": [] }));
        }));
        assert!(chat.rows().is_empty());
    }

    #[test]
    fn keeps_why_a_turn_failed_when_the_account_was_to_blame() {
        let mut chat = Chat::new();
        chat.error(json!({ "message": "Not logged in", "failure": { "kind": "signIn", "account": "Work" } }));
        assert_eq!(chat.head().error.as_deref(), Some("Not logged in"));
        assert_eq!(
            chat.head().failure,
            Some(ChatFailure {
                kind: FailureKind::SignIn,
                details: None,
                account: Some("Work".into()),
                resumes_at: None,
                carry_on_with: None,
                verify_at: None,
            })
        );
    }
}

mod tool_output {
    use super::*;

    fn output(raw_output: Value) -> Option<ToolOutput> {
        tools::tool_output("ls", Some("execute"), Some(&raw_output), None)
    }

    fn printed(text: &str) -> Option<ToolOutput> {
        Some(ToolOutput {
            text: text.into(),
            cut: false,
            exit_code: None,
            image: None,
            page: None,
        })
    }

    #[test]
    fn reads_claudes_result_whether_it_arrives_as_a_string_or_as_blocks() {
        assert_eq!(output(json!("a\nb\n")), printed("a\nb"));
        assert_eq!(
            output(json!([{ "type": "text", "text": "one" }, { "type": "text", "text": "two" }]))
                .map(|output| output.text),
            Some("one\ntwo".into())
        );
    }

    #[test]
    fn reads_codexs_formatted_output_and_an_mcp_calls_result() {
        assert_eq!(
            output(json!({ "formatted_output": "done", "exit_code": 0 })),
            Some(ToolOutput {
                text: "done".into(),
                cut: false,
                exit_code: Some(0),
                image: None,
                page: None,
            })
        );
        let mcp = json!({ "result": { "content": [{ "type": "text", "text": "3 hits" }] }, "error": null });
        assert_eq!(
            tools::tool_output("mcp.docs.search", Some("execute"), Some(&mcp), None)
                .map(|output| output.text),
            Some("3 hits".into())
        );
    }

    #[test]
    fn keeps_the_picture_an_mcp_call_sent_back() {
        let raw = json!([{ "type": "image", "source": { "type": "base64" } }]);
        let content = json!([{ "type": "content", "content": { "type": "image", "data": "SEVMTE8=", "mimeType": "image/png" } }]);
        assert_eq!(
            tools::tool_output(
                "mcp__sikemux-tools__browser_screenshot",
                Some("other"),
                Some(&raw),
                Some(&content)
            ),
            Some(ToolOutput {
                text: String::new(),
                cut: false,
                exit_code: None,
                image: Some(OutputImage {
                    data: "SEVMTE8=".into(),
                    mime_type: "image/png".into(),
                }),
                page: None,
            })
        );
    }

    #[test]
    fn says_an_empty_command_printed_nothing_rather_than_nothing_at_all() {
        assert_eq!(output(json!("")), printed(""));
    }

    #[test]
    fn keeps_the_head_of_a_long_output_and_says_it_was_cut() {
        let long: Vec<String> = (0..1000).map(|index| format!("line {index}")).collect();
        let kept = output(json!(long.join("\n"))).expect("output");
        assert!(kept.cut);
        assert_eq!(kept.text.split('\n').count(), 400);
        assert!(kept.text.starts_with("line 0\n"));
    }

    #[test]
    fn joins_what_a_command_wrote_to_both_streams_skipping_an_empty_one() {
        assert_eq!(
            output(json!({ "stdout": "built", "stderr": "1 warning" })).map(|output| output.text),
            Some("built\n1 warning".into())
        );
        assert_eq!(
            output(json!({ "stdout": "", "stderr": "boom" })).map(|output| output.text),
            Some("boom".into())
        );
    }

    #[test]
    fn reads_an_error_given_as_text_or_as_an_object_with_a_message() {
        assert_eq!(
            output(json!({ "error": "timed out" })).map(|output| output.text),
            Some("timed out".into())
        );
        assert_eq!(
            output(json!({ "error": { "message": "denied" } })).map(|output| output.text),
            Some("denied".into())
        );
    }

    #[test]
    fn has_nothing_to_show_when_the_call_handed_back_nothing_it_can_read() {
        assert_eq!(output(json!({ "exit_code": 0 })), None);
        assert_eq!(output(json!(42)), None);
        assert_eq!(output(json!([{ "type": "image" }])), None);
    }

    #[test]
    fn keeps_the_head_of_one_very_long_line_and_says_it_was_cut() {
        let kept = output(json!("x".repeat(20_000))).expect("output");
        assert!(kept.cut);
        assert_eq!(kept.text.len(), 16_000);
    }

    #[test]
    fn lets_go_of_a_picture_too_big_or_not_a_picture_or_with_no_bytes() {
        let mcp = |content: Value| {
            tools::tool_output("mcp__x__shot", Some("other"), None, Some(&content))
        };
        assert_eq!(
            mcp(
                json!([{ "type": "content", "content": { "type": "image", "data": "A".repeat(1024 * 1024 + 1), "mimeType": "image/png" } }])
            ),
            None
        );
        assert_eq!(
            mcp(
                json!([{ "type": "content", "content": { "type": "image", "data": "AAAA", "mimeType": "text/plain" } }])
            ),
            None
        );
        assert_eq!(
            mcp(
                json!([{ "type": "content", "content": { "type": "image", "mimeType": "image/png" } }, "stray"])
            ),
            None
        );
    }

    #[test]
    fn leaves_reads_and_edits_alone_since_their_rows_already_show_what_they_touched() {
        assert_eq!(
            tools::tool_output("src/app.ts", Some("read"), Some(&json!("export {}")), None),
            None
        );
        assert_eq!(
            tools::tool_output("src/app.ts", Some("edit"), Some(&json!("ok")), None),
            None
        );
    }

    fn description(kind: &str, raw_input: Value) -> Option<String> {
        tools::call(&record(
            json!({ "toolCallId": "tool-1", "title": "ls", "kind": kind, "rawInput": raw_input }),
        ))
        .description
    }

    #[test]
    fn reads_what_claude_said_a_command_is_for() {
        assert_eq!(
            description(
                "execute",
                json!({ "command": "pnpm build", "description": " Build the site " })
            ),
            Some("Build the site".into())
        );
    }

    #[test]
    fn has_no_description_for_a_codex_command_or_a_call_that_is_not_a_command() {
        assert_eq!(
            description(
                "execute",
                json!({ "command": "pnpm build", "cwd": "/repo" })
            ),
            None
        );
        assert_eq!(
            description("read", json!({ "description": "Read it" })),
            None
        );
    }
}

mod tool_duration {
    use super::*;

    #[test]
    fn times_a_call_it_watched_run() {
        let mut chat = Chat::new();
        chat.at(1_000)
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "cargo check", "status": "pending" }));
        chat.at(43_000)
            .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
        let part = first_tool(&mut chat);
        assert_eq!(
            part.ended_at.unwrap_or(0) - part.started_at.unwrap_or(0),
            42_000
        );
    }

    #[test]
    fn claims_no_time_for_a_call_that_was_already_over_when_the_session_reloaded() {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "pnpm rust:test", "status": "completed" }));
        let part = first_tool(&mut chat);
        assert_eq!(part.started_at, None);
        assert_eq!(part.tool.status, Some(ToolStatus::Completed));
    }
}

mod row_meta {
    use super::*;

    fn last_meta(chat: &mut Chat) -> Option<RowMeta> {
        chat.rows().last().and_then(|row| row.meta.clone())
    }

    fn rate(chat: &mut Chat) -> Option<f64> {
        last_meta(chat).expect("the answer's line").rate
    }

    #[test]
    fn reads_the_rate_off_a_turn_it_watched_stream() {
        let mut chat = Chat::running();
        chat.at(0).update(chunk(&"a".repeat(40), "m1"));
        chat.at(2_000)
            .update(chunk(&"b".repeat(40), "m1"))
            .turn_completed(None);
        let rate = rate(&mut chat).expect("a rate");
        assert!((rate - 10.0).abs() < 1e-9, "{rate}");
    }

    #[test]
    fn times_the_writing_and_not_the_tool_call_waited_on_in_the_middle_of_it() {
        let mut chat = Chat::running();
        chat.at(0).update(chunk(&"a".repeat(40), "m1"));
        chat.at(1_000).update(chunk(&"b".repeat(40), "m1"));
        chat.at(60_000)
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "cargo check", "status": "completed" }))
            .update(chunk(&"c".repeat(40), "m2"));
        chat.at(61_000)
            .update(chunk(&"d".repeat(40), "m2"))
            .turn_completed(None);
        let rate = rate(&mut chat).expect("a rate");
        assert!((rate - 20.0).abs() < 1e-9, "{rate}");
    }

    #[test]
    fn excludes_tool_waits_and_discrete_thought_summaries_when_message_id_is_absent() {
        let mut chat = Chat::running();
        chat.at(5_000)
            .update(say("agent_thought_chunk", &"t".repeat(300)));
        chat.at(9_500)
            .update(say("agent_thought_chunk", &"t".repeat(450)));
        chat.at(14_000)
            .update(say("agent_thought_chunk", &"t".repeat(600)));
        chat.at(20_000).update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Read file",
            "status": "in_progress",
        }));
        chat.at(35_000).update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t1",
            "status": "completed",
        }));
        chat.at(40_000)
            .update(say("agent_message_chunk", &"a".repeat(200)));
        chat.at(40_500)
            .update(say("agent_message_chunk", &"b".repeat(200)));
        chat.at(41_000)
            .update(say("agent_message_chunk", &"c".repeat(200)))
            .turn_completed(None);
        let rate = rate(&mut chat).expect("a rate");
        assert!((rate - 150.0).abs() < 1e-9, "{rate}");
    }

    #[test]
    fn ignores_instantaneous_thought_bursts_when_measuring_stream_rate() {
        let mut chat = Chat::running();
        chat.at(0).update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "m1",
            "content": { "type": "text", "text": "t".repeat(400) },
        }));
        chat.at(2).update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "m1",
            "content": { "type": "text", "text": "t".repeat(400) },
        }));
        chat.at(5_000).update(chunk(&"a".repeat(200), "m1"));
        chat.at(6_000)
            .update(chunk(&"b".repeat(200), "m1"))
            .turn_completed(None);
        let rate = rate(&mut chat).expect("a rate");
        assert!((rate - 100.0).abs() < 1e-9, "{rate}");
    }

    #[test]
    fn gives_no_rate_for_a_burst_too_short_to_measure() {
        let mut chat = Chat::running();
        chat.at(0).update(chunk("hello", "m1"));
        chat.at(100)
            .update(chunk(" there", "m1"))
            .turn_completed(None);
        assert_eq!(rate(&mut chat), None);
    }

    #[test]
    fn puts_a_whole_answers_line_where_it_ends_and_none_in_the_middle_of_one() {
        let mut chat = Chat::new();
        chat.prompt(json!({ "text": "wire it up", "paths": [] }))
            .update(chunk("Looking now.", "m1"))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "rg wire", "status": "completed" }))
            .update(chunk("Wired.", "m2"))
            .turn_completed(None);
        let rows = chat.rows();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].meta, None);
        assert_eq!(rows[2].meta, None);
        assert_eq!(
            rows[3].meta.as_ref().map(|meta| meta.from.as_str()),
            Some(rows[1].id.as_str())
        );
    }

    #[test]
    fn stamps_a_prompt_with_when_it_was_sent_and_its_answer_with_when_the_turn_finished_and_how_long_it_took(
    ) {
        let sent = 1_790_000_000_000;
        let mut chat = Chat::new();
        chat.at(sent)
            .prompt(json!({ "text": "check the build", "paths": [] }))
            .turn_started();
        chat.at(sent + 4_000).update(chunk("Looking.", "m1"));
        chat.at(sent + 120_000)
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "cargo check", "status": "completed" }))
            .update(chunk("It builds.", "m2"));
        assert_eq!(last_meta(&mut chat), None);

        let finished = sent + (4 * 60 + 52) * 1000;
        chat.at(finished).turn_completed(None);
        let rows = chat.rows();
        assert_eq!(rows[0].sent_at, Some(sent));
        let meta = rows
            .last()
            .and_then(|row| row.meta.clone())
            .expect("the answer's line");
        assert_eq!(meta.at, Some(finished));
        assert_eq!(meta.took, Some((4 * 60 + 52) * 1000));
    }

    #[test]
    fn has_no_time_for_history_replayed_after_a_reconnect() {
        let mut chat = Chat::new();
        chat.update(chunk("from before", "m1")).turn_completed(None);
        let rows = chat.rows();
        assert_eq!(rows[0].sent_at, None);
        assert_eq!(rows[0].ended_at, None);
        let meta = rows[0].meta.clone().expect("the answer's line");
        assert_eq!((meta.at, meta.took), (None, None));
    }
}

mod diff {
    use super::*;

    fn signs(lines: &[DiffLine]) -> Vec<String> {
        lines
            .iter()
            .map(|line| format!("{}{}", line.sign, line.text))
            .collect()
    }

    fn marked(line: &DiffLine) -> &str {
        let mark = line.mark.as_ref().expect("a marked span");
        (line.text)
            .get(mark[0] as usize..mark[1] as usize)
            .expect("the span falls on character boundaries")
    }

    #[test]
    fn numbers_both_sides_and_keeps_what_did_not_change() {
        let lines = tools::diff_lines("a\nb\nc\n", "a\nB\nc\n").expect("lines");
        assert_eq!(signs(&lines), vec![" a", "-b", "+B", " c"]);
        assert_eq!((lines[0].old_line, lines[0].new_line), (Some(1), Some(1)));
        assert_eq!(lines[1].old_line, Some(2));
        assert_eq!(lines[2].new_line, Some(2));
        assert_eq!((lines[3].old_line, lines[3].new_line), (Some(3), Some(3)));
    }

    #[test]
    fn marks_the_span_that_changed_when_one_line_replaces_one_line() {
        let lines = tools::diff_lines(
            "    background: var(--pane);\n",
            "    background: transparent;\n",
        )
        .expect("lines");
        let deleted = lines
            .iter()
            .find(|line| line.sign == "-")
            .expect("a deleted line");
        let added = lines
            .iter()
            .find(|line| line.sign == "+")
            .expect("an added line");
        assert_eq!(marked(deleted), "var(--pane)");
        assert_eq!(marked(added), "transparent");
    }

    #[test]
    fn leaves_two_unrelated_lines_unmarked_rather_than_inventing_a_span() {
        let lines = tools::diff_lines("alpha\n", "beta\n").expect("lines");
        assert!(lines.iter().all(|line| line.mark.is_none()));
    }

    #[test]
    fn reads_an_insertion_as_added_lines_not_as_a_rewrite() {
        let lines = tools::diff_lines("one\ntwo\n", "one\nextra\ntwo\n").expect("lines");
        assert_eq!(signs(&lines), vec![" one", "+extra", " two"]);
    }

    #[test]
    fn gives_up_on_a_change_too_large_to_read_in_a_transcript() {
        let big: Vec<String> = (0..900).map(|index| format!("line {index}")).collect();
        let big = big.join("\n");
        assert_eq!(tools::diff_lines(&big, &format!("{big}\nmore")), None);
    }

    #[test]
    fn keeps_a_line_both_sides_share_in_the_middle_of_a_rewrite() {
        let lines = tools::diff_lines("head\na\nkeep\nb\ntail\n", "head\nx\nkeep\ny\nz\ntail\n")
            .expect("lines");
        assert_eq!(
            signs(&lines),
            vec![" head", "-a", "+x", " keep", "-b", "+y", "+z", " tail"]
        );
        let keep = lines
            .iter()
            .find(|line| line.text == "keep")
            .expect("the kept line");
        assert_eq!((keep.old_line, keep.new_line), (Some(3), Some(3)));
    }

    #[test]
    fn reads_a_line_moved_up_past_another_as_one_added_and_one_deleted() {
        let lines = tools::diff_lines("a\nb\nc\n", "c\na\nb\n").expect("lines");
        assert_eq!(signs(&lines), vec!["+c", " a", " b", "-c"]);
    }

    #[test]
    fn marks_nothing_inside_a_block_of_several_lines_replaced_by_several() {
        let lines = tools::diff_lines(
            "const first = 1;\nconst second = 2;\n",
            "const first = 10;\nconst second = 20;\n",
        )
        .expect("lines");
        assert_eq!(
            lines
                .iter()
                .map(|line| line.sign.as_str())
                .collect::<Vec<_>>(),
            vec!["-", "-", "+", "+"]
        );
        assert!(lines.iter().all(|line| line.mark.is_none()));
    }

    #[test]
    fn does_not_mark_a_very_long_line() {
        let long = "x".repeat(250);
        let lines = tools::diff_lines(&format!("{long}a\n"), &format!("{long}b\n")).expect("lines");
        assert!(lines.iter().all(|line| line.mark.is_none()));
    }

    #[test]
    fn reads_an_empty_file_emptied_as_no_lines_at_all() {
        assert_eq!(tools::diff_lines("", ""), Some(Vec::new()));
        let lines = tools::diff_lines("", "only\n").expect("lines");
        assert_eq!(
            lines
                .iter()
                .map(|line| line.sign.as_str())
                .collect::<Vec<_>>(),
            vec!["+"]
        );
    }

    fn counted(diff: Option<sikemux_view::chat::ToolDiff>) -> Option<(String, u64, u64)> {
        diff.map(|diff| (diff.path, diff.adds, diff.dels))
    }

    fn of_content(content: Value) -> Option<(String, u64, u64)> {
        counted(tools::tool_diff(Some(&content), None))
    }

    fn of_input(input: Value) -> Option<(String, u64, u64)> {
        counted(tools::tool_diff(None, Some(&input)))
    }

    fn change(path: &str, adds: u64, dels: u64) -> Option<(String, u64, u64)> {
        Some((path.into(), adds, dels))
    }

    #[test]
    fn takes_the_change_the_adapter_already_computed() {
        assert_eq!(
            of_content(json!([{
                "type": "diff",
                "path": "src/styles/stage.css",
                "oldText": "background: var(--pane);\n",
                "newText": "background: transparent;\n",
            }])),
            change("src/styles/stage.css", 1, 1)
        );
    }

    #[test]
    fn falls_back_to_what_the_tool_was_asked_to_do() {
        assert_eq!(
            of_input(
                json!({ "file_path": "src/app.ts", "old_string": "a\n", "new_string": "a\nb\n" })
            ),
            change("src/app.ts", 1, 0)
        );
    }

    #[test]
    fn reads_a_write_of_a_new_file_as_all_additions() {
        assert_eq!(
            of_input(json!({ "file_path": "src/new.ts", "content": "one\ntwo\n" })),
            change("src/new.ts", 2, 0)
        );
    }

    #[test]
    fn finds_a_diff_wrapped_in_a_content_block_and_skips_the_blocks_that_are_not_one() {
        assert_eq!(
            of_content(json!([
                "stray",
                { "type": "content", "content": { "type": "text", "text": "Editing" } },
                { "type": "diff", "newText": "no path\n" },
                { "type": "content", "content": { "type": "diff", "path": "src/new.ts", "newText": "one\n" } },
            ])),
            change("src/new.ts", 1, 0)
        );
    }

    #[test]
    fn falls_back_to_the_raw_input_when_the_content_has_no_diff() {
        let content = json!([{ "type": "text", "text": "ok" }]);
        let input = json!({ "path": "a.ts", "oldText": "a\n", "newText": "b\n" });
        assert_eq!(
            counted(tools::tool_diff(Some(&content), Some(&input))),
            change("a.ts", 1, 1)
        );
        assert_eq!(
            of_input(json!({ "filePath": "b.ts", "content": "x\n" })),
            change("b.ts", 1, 0)
        );
    }

    #[test]
    fn has_nothing_to_show_when_it_cannot_tell_what_was_written_or_it_is_too_big_to_read() {
        assert_eq!(
            of_input(json!({ "file_path": "a.ts", "old_string": "a\n" })),
            None
        );
        assert_eq!(of_input(json!("edit a.ts")), None);
        let big: Vec<String> = (0..1300).map(|index| format!("line {index}")).collect();
        assert_eq!(
            of_input(json!({ "file_path": "big.ts", "content": big.join("\n") })),
            None
        );
    }

    #[test]
    fn has_nothing_to_show_for_a_call_that_changed_no_file() {
        assert_eq!(of_input(json!({ "command": "pnpm test" })), None);
        assert_eq!(
            of_input(
                json!({ "file_path": "src/app.ts", "old_string": "same\n", "new_string": "same\n" })
            ),
            None
        );
    }

    #[test]
    fn says_no_failure_for_a_call_that_did_not_fail() {
        assert_eq!(
            tools::tool_failure(Some("completed"), Some(&json!("error"))),
            None
        );
    }

    #[test]
    fn reads_a_failure_from_plain_text_or_from_whichever_field_the_adapter_used() {
        let failed = |raw: Value| tools::tool_failure(Some("failed"), Some(&raw));
        assert_eq!(
            failed(json!(" no such file \n")),
            Some("no such file".into())
        );
        assert_eq!(
            failed(json!({ "output": "out", "stderr": "err" })),
            Some("out".into())
        );
        assert_eq!(failed(json!({ "error": "denied" })), Some("denied".into()));
    }

    #[test]
    fn says_no_failure_when_it_left_no_words_behind() {
        assert_eq!(
            tools::tool_failure(Some("failed"), Some(&json!("   "))),
            None
        );
        assert_eq!(
            tools::tool_failure(Some("failed"), Some(&json!({ "code": 1 }))),
            None
        );
        assert_eq!(tools::tool_failure(Some("failed"), None), None);
    }

    #[test]
    fn cuts_a_long_failure_short() {
        assert_eq!(
            tools::tool_failure(Some("failed"), Some(&json!("e".repeat(500)))),
            Some(format!("{}…", "e".repeat(400)))
        );
    }
}

mod pages {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn shown(
        title: &str,
        status: &str,
        raw_output: Option<Value>,
        content: Option<Value>,
    ) -> Option<PageRef> {
        tools::tool_page(title, Some(status), raw_output.as_ref(), content.as_ref())
    }

    fn printed() -> Option<Value> {
        Some(json!(
            json!({ "page": { "id": ID, "title": "Revenue" }, "note": "shown" }).to_string()
        ))
    }

    const PAGE_SHOW: &str = "mcp__sikemux-tools__page_show";

    #[test]
    fn reads_the_page_a_finished_page_show_printed() {
        assert_eq!(
            shown(PAGE_SHOW, "completed", printed(), None),
            Some(PageRef {
                id: ID.into(),
                title: "Revenue".into(),
            })
        );
    }

    #[test]
    fn reads_it_from_mcp_blocks_and_from_content_when_the_host_keeps_it_there() {
        let text = json!({ "page": { "id": ID, "title": "Revenue" } }).to_string();
        let page = Some(PageRef {
            id: ID.into(),
            title: "Revenue".into(),
        });
        assert_eq!(
            shown(
                PAGE_SHOW,
                "completed",
                Some(json!({ "result": { "content": [{ "type": "text", "text": text }] } })),
                None
            ),
            page
        );
        assert_eq!(
            shown(
                PAGE_SHOW,
                "completed",
                None,
                Some(json!([{ "type": "content", "content": { "type": "text", "text": text } }]))
            ),
            page
        );
    }

    #[test]
    fn finds_a_page_under_any_hosts_way_of_naming_the_tool() {
        assert!(shown("sikemux-tools.page_show", "completed", printed(), None).is_some());
    }

    #[test]
    fn ignores_other_tools_unfinished_calls_and_anything_that_is_not_a_page_id() {
        assert_eq!(
            shown("mcp__sikemux-tools__ui_open", "completed", printed(), None),
            None
        );
        assert_eq!(shown(PAGE_SHOW, "in_progress", printed(), None), None);
        let escape = json!({ "page": { "id": "../../etc/passwd", "title": "x" } }).to_string();
        assert_eq!(
            shown(PAGE_SHOW, "completed", Some(json!(escape)), None),
            None
        );
        assert_eq!(
            shown(
                PAGE_SHOW,
                "completed",
                Some(json!("path must be absolute")),
                None
            ),
            None
        );
    }
}

mod prompt_context {
    use super::*;

    const URI: &str = "https://github.com/o/r/issues/12";

    fn issue() -> SentContext {
        SentContext::new(URI.into(), "Login crashes".into())
    }

    #[test]
    fn reads_back_sections_written_into_the_text() {
        let sent = format!("fix this\n\n### Login crashes\n{URI}\n\n```\nIssue #12: Login crashes\n\nIt crashes.\n```");
        assert_eq!(
            prompt::split_sent_context(&sent),
            ("fix this".to_owned(), vec![issue()])
        );
    }

    #[test]
    fn reads_back_what_claudes_adapter_wrote_for_an_embedded_item() {
        let sent = format!("fix this{URI}\n<context ref=\"{URI}\">\nIssue #12: Login crashes\n\nIt crashes.\n</context>");
        assert_eq!(
            prompt::split_sent_context(&sent),
            (
                "fix this".to_owned(),
                vec![SentContext::new(
                    URI.into(),
                    "Issue #12: Login crashes".into()
                )]
            )
        );
    }

    #[test]
    fn a_sent_reply_keeps_its_pill_where_it_was_typed() {
        const REPLY: &str = "sikemux://reply/m4#m4:t1.2";
        const QUOTE: &str =
            "**Teammates' messages:** they reach the lead as one letter once its turn ends.";
        const WRITTEN: &str = "why do “Teammates' messages: they…” wait";
        let sent = [
            Chat::new()
                .prompt(json!({
                    "text": WRITTEN,
                    "context": [{ "uri": REPLY, "title": "Earlier answer", "quote": QUOTE }],
                }))
                .rows(),
            Chat::new()
                .update(say(
                    "user_message_chunk",
                    &format!("{WRITTEN}{REPLY}\n<context ref=\"{REPLY}\">\n{QUOTE}\n</context>"),
                ))
                .rows(),
        ];
        for rows in sent {
            let spans: Vec<_> = (rows[0].spans.iter())
                .map(|span| (span.text.as_str(), span.chip.clone()))
                .collect();
            assert_eq!(
                spans,
                [
                    ("why do ", None),
                    (
                        "“Teammates' messages: they…”",
                        Some(SentChip {
                            kind: SentChipKind::Reply,
                            label: "Teammates' messages: they…".into(),
                            carried: Some(REPLY.into()),
                        })
                    ),
                    (" wait", None),
                ]
            );
            assert_eq!(rows[0].context[0].quote.as_deref(), Some(QUOTE));
        }
    }

    #[test]
    fn a_call_reply_folds_to_clean_words_and_a_call_chip() {
        const CALL: &str = "sikemux://call/question-b7de9e7a6be144c88d7a66300c01dc84";
        const TITLE: &str = "Browser Profiles UI";
        const WRITTEN: &str = "Yeah but there is no edit spaces section in side rail";
        let body = format!(
            "{TITLE}\nOn your call question-b7de9e7a6be144c88d7a66300c01dc84 \"{TITLE}\", which stays open."
        );
        let sent = [
            Chat::new()
                .prompt(json!({
                    "text": WRITTEN,
                    "context": [{ "uri": CALL, "title": TITLE }],
                }))
                .rows(),
            Chat::new()
                .update(say(
                    "user_message_chunk",
                    &format!("{WRITTEN}{CALL}\n<context ref=\"{CALL}\">\n{body}\n</context>"),
                ))
                .rows(),
        ];
        for rows in sent {
            assert_eq!(rows[0].parts.len(), 1);
            assert!(
                matches!(&rows[0].parts[0], ChatPart::Text { text, .. } if text == WRITTEN),
                "visible bubble text must not carry the call prefix: {:?}",
                rows[0].parts
            );
            assert_eq!(
                rows[0].context,
                vec![SentContext::new(CALL.into(), TITLE.into())]
            );
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        assert_eq!(
            prompt::split_sent_context("### Heading\nnot a section"),
            ("### Heading\nnot a section".to_owned(), Vec::new())
        );
    }
}

mod transcript {
    use super::*;

    const TASK: &str = "Find the bug\nThen explain it";

    fn spawned() -> Chat {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "s1", "name": "explorer", "task": TASK }));
        chat
    }

    #[test]
    fn reports_the_last_tool_the_subagent_called() {
        let mut chat = spawned();
        chat.update_in("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "a", "title": "/src/one.ts", "kind": "read", "status": "completed" }))
            .update_in("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "b", "title": "/src/two.ts", "kind": "read", "status": "completed" }))
            .update_in("s1", say("agent_message_chunk", "c"));
        let card = card_of(&chat.rows()[0].parts[0]);
        assert_eq!(card.calls, 2);
        let last = card.last_tool.expect("its last call");
        assert_eq!(
            (last.title.as_str(), last.kind.as_deref()),
            ("/src/two.ts", Some("read"))
        );
    }

    #[test]
    fn falls_back_to_its_task_before_it_has_called_anything() {
        let mut chat = spawned();
        chat.update_in("s1", say("agent_message_chunk", "a"));
        let card = card_of(&chat.rows()[0].parts[0]);
        assert_eq!(card.last_tool, None);
        assert_eq!(card.task, TASK);
    }

    #[test]
    fn lists_only_subagents_still_at_work_in_transcript_order() {
        let spawn = |session: &str| json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": session });
        let mut chat = Chat::new();
        chat.update(spawn("s1"))
            .update(say("agent_message_chunk", "x"))
            .update(spawn("s2"))
            .update(spawn("s3"))
            .update(json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "s2", "state": "completed" }));
        let running: Vec<&str> = chat
            .head()
            .running_subagents
            .iter()
            .map(|card| card.session_id.as_str())
            .collect();
        assert_eq!(running, vec!["s1", "s3"]);
    }

    /// @Pageone's turns on 22 Nov ended this way, and each drew an empty bullet.
    #[test]
    fn a_turn_that_ends_on_a_lone_dash_leaves_no_text_for_it() {
        let texts = |rows: &[ChatMessage]| -> Vec<String> {
            (rows.iter().flat_map(|row| &row.parts))
                .filter_map(|part| match part {
                    ChatPart::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        let mut chat = Chat::running();
        chat.update(chunk("Now comparing against the official file.", "msg-1"))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "send", "title": "agent_send", "kind": "other", "status": "completed" }))
            .update(chunk("-", "msg-2"));
        chat.flush();
        chat.turn_completed(Some("end_turn"));
        let changes = chat.flush();
        assert!(
            changes.iter().any(
                |change| matches!(change, ChatChange::Row { row, .. } if row.parts.is_empty())
            ),
            "the client is sent the dash's row again without it: {changes:?}"
        );
        assert_eq!(
            texts(&chat.rows()),
            ["Now comparing against the official file."]
        );

        let mut listed = Chat::running();
        listed
            .update(chunk("-", "msg-1"))
            .update(chunk(" one thing", "msg-1"));
        listed.turn_completed(Some("end_turn"));
        assert_eq!(texts(&listed.rows()), ["- one thing"]);
    }

    /// @Reach on Antigravity said "\n\n-" between its tool calls and thoughts on
    /// 22 Nov, with no message id, and each drew an empty bullet mid-turn.
    #[test]
    fn a_lone_dash_mid_turn_goes_when_the_next_part_opens() {
        let said = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        let mut chat = Chat::running();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls", "kind": "execute", "status": "completed" }))
            .update(said("\n\n-"));
        chat.flush();
        chat.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Next, the OG card." } }))
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "cp", "kind": "execute", "status": "in_progress" }));
        let changes = chat.flush();
        assert!(
            changes.iter().any(
                |change| matches!(change, ChatChange::Row { row, .. } if row.parts.len() == 3)
            ),
            "the client is sent the dash's row again without it: {changes:?}"
        );
        let rows = chat.rows();
        let kinds: Vec<&str> = (rows.iter().flat_map(|row| &row.parts))
            .map(|part| match part {
                ChatPart::Text { .. } => "text",
                ChatPart::Thought { .. } => "thought",
                ChatPart::Tool { .. } => "tool",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["tool", "thought", "tool"]);
    }

    /// @Iceburg on Antigravity (Gemini 4 Neon, 10 Dec) stayed in one open turn while
    /// background commands ran: emitting "\n\n-" before Trigger 7503 steered it, "-" before
    /// Trigger 7505 steered it, then "-\n" between tools and live "\n\n-\n" before Thinking.
    #[test]
    fn steered_and_live_antigravity_lone_dashes_leave_no_empty_bullets() {
        let said = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        let thought = |text: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } });
        let tool = |id: &str, title: &str, status: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "execute", "status": status });
        let trigger = |id: u32, body: &str| {
            json!({
                "text": format!(
                    "<agent-message from=\"Trigger\" agent-id=\"trigger\" cli=\"sikemux\" note=\"Sent by trigger {id}.\">\n{body}\n</agent-message>"
                ),
                "paths": []
            })
        };

        let mut chat = Chat::new();
        chat.prompt(json!({ "text": "Run Nanbeige BF16 vs INT4 benchmark", "paths": [] }))
            .turn_started()
            .update(tool("call_1", "bench.quantcliff eval", "in_progress"))
            .update(tool("call_2", "mcp__sikemux-tools__trigger", "completed"))
            .update(said("\n\n-"));
        chat.flush();

        // Trigger 7503 steers the still-open turn (no turn_completed event).
        chat.prompt(trigger(7503, "Check BF16 Stage 1 eval progress (30m)"))
            .update(tool("call_3", "Run manage_task", "completed"))
            .update(tool("call_4", "mcp__sikemux-tools__trigger", "completed"))
            .update(said("-"));
        chat.flush();

        // Trigger 7505 steers again, followed by thought, mid-turn "-\n", more tools, and live "\n\n-\n".
        chat.prompt(trigger(7505, "Check BF16 Stage 1 progress (45m)"))
            .update(tool("call_5", "Run manage_task", "completed"))
            .update(thought(
                "Initial suspicion of execution timeouts proved unfounded.",
            ))
            .update(tool("call_6", "mcp__sikemux-tools__trigger", "completed"))
            .update(said("-\n"))
            .update(tool("call_7", "Run manage_task", "completed"))
            .update(tool("call_8", "wc -l ckpt", "completed"))
            .update(said("\n\n-\n"));
        chat.flush();

        let rows = chat.rows();
        let assistant_rows: Vec<&ChatMessage> = rows
            .iter()
            .filter(|row| row.role == ChatRole::Assistant)
            .collect();
        assert_eq!(assistant_rows.len(), 3, "three assistant runs: {rows:?}");

        // Steered turns 1 and 2 dropped their lone dashes and stayed folded cleanly.
        for (ix, row) in assistant_rows[..2].iter().enumerate() {
            let texts: Vec<&str> = row
                .parts
                .iter()
                .filter_map(|part| match part {
                    ChatPart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.is_empty(),
                "turn {} must drop trailing lone dash on steer: {texts:?}",
                ix + 1
            );
            assert!(
                row.fold.is_some(),
                "turn {} should fold cleanly without a ghost reply: {row:?}",
                ix + 1
            );
        }

        // Turn 3 dropped mid-turn "-\n", and its live trailing "\n\n-\n" parses to zero blocks.
        let live_texts: Vec<(&str, Option<&Value>)> = assistant_rows[2]
            .parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Text { text, md, .. } => {
                    Some((text.as_str(), md.as_ref().map(|m| &m.blocks)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(live_texts.len(), 1, "mid-turn dash dropped: {live_texts:?}");
        assert_eq!(live_texts[0].0, "\n\n-\n");
        assert_eq!(
            live_texts[0].1,
            Some(&json!([])),
            "live trailing lone dash must parse to zero markdown blocks"
        );

        // Ending on an error also drops the trailing lone dash.
        chat.error(json!({ "message": "interrupted" }));
        chat.flush();
        let ended_rows = chat.rows();
        let ended_texts: Vec<&str> = ended_rows
            .last()
            .unwrap()
            .parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            ended_texts.is_empty(),
            "turn-ending error must drop lone dash: {ended_texts:?}"
        );
    }

    /// @Chief on Antigravity emitted "\n\n-" both right after real prose before
    /// turn_completed and between a tool_call and its tool_call_update.
    #[test]
    fn antigravity_trailing_and_inter_tool_lone_dashes_do_not_leak_into_text() {
        let said = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        let texts_of = |rows: &[ChatMessage]| -> Vec<String> {
            rows.iter()
                .filter(|row| row.role == ChatRole::Assistant)
                .flat_map(|row| &row.parts)
                .filter_map(|part| match part {
                    ChatPart::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };

        // 1. Real prose followed by a "\n\n-" filler chunk before turn_completed.
        let mut prose = Chat::running();
        prose
            .update(said("All checks passed on `main`."))
            .update(said("\n\n-"));
        prose.flush();
        prose.turn_completed(Some("end_turn"));
        let changes = prose.flush();
        assert!(
            changes.iter().any(|change| matches!(
                change,
                ChatChange::Part { part: ChatPart::Text { text, .. }, .. }
                if text == "All checks passed on `main`."
            )),
            "trimming trailing lone dash must resend the cleaned text part: {changes:?}"
        );
        assert_eq!(texts_of(&prose.rows()), ["All checks passed on `main`."]);

        // 2. "\n\n-" between tool_call and tool_call_update must not survive or prefix later text.
        let mut mid_tool = Chat::running();
        mid_tool
            .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "promote.sh", "kind": "execute", "status": "in_progress" }))
            .update(said("\n\n-"))
            .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "title": "promote.sh", "status": "completed" }));
        mid_tool.flush();
        assert!(
            texts_of(&mid_tool.rows()).is_empty(),
            "tool_call_update must drop the stray dash emitted while the tool ran"
        );
        mid_tool
            .update(said("Promoted cleanly."))
            .turn_completed(Some("end_turn"));
        assert_eq!(texts_of(&mid_tool.rows()), ["Promoted cleanly."]);

        // 3. "-" emitted before update_steps must drop rather than prefix later text.
        let mut steps = Chat::running();
        steps
            .update(said("-"))
            .update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "s1",
                "title": "update_steps",
                "status": "completed",
                "rawInput": { "steps": [{ "title": "Verify", "status": "in_progress" }] }
            }))
            .update(said("Step updated."))
            .turn_completed(Some("end_turn"));
        assert_eq!(texts_of(&steps.rows()), ["Step updated."]);

        // 4. Real markdown (lists, horizontal rules, code fences) and user "-" stay intact.
        let mut preserved = Chat::new();
        preserved
            .prompt(json!({ "text": "-", "paths": [] }))
            .turn_started()
            .update(said("- item one\n- item two\n\n---"))
            .turn_completed(Some("end_turn"));
        let rows = preserved.rows();
        let user_texts: Vec<&str> = rows
            .iter()
            .filter(|row| row.role == ChatRole::User)
            .flat_map(|row| &row.parts)
            .filter_map(|part| match part {
                ChatPart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(user_texts, ["-"]);
        assert_eq!(texts_of(&rows), ["- item one\n- item two\n\n---"]);

        let mut fenced = Chat::running();
        fenced
            .update(said("```text\n-\n```"))
            .turn_completed(Some("end_turn"));
        assert_eq!(texts_of(&fenced.rows()), ["```text\n-\n```"]);
    }
}

mod tool_labels {
    use super::*;

    fn kept_while_running_and_once_finished(
        title: &str,
        raw_input: Value,
    ) -> (Option<Value>, Option<Value>) {
        let mut chat = Chat::new();
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": title, "status": "in_progress", "rawInput": raw_input }));
        let live = first_tool(&mut chat).tool.raw_input;
        chat.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
        (live, first_tool(&mut chat).tool.raw_input)
    }

    #[test]
    fn draws_the_same_row_from_the_arguments_a_finished_call_keeps() {
        let (live, kept) = kept_while_running_and_once_finished(
            "mcp__sikemux-tools__browser_upload",
            json!({ "paths": ["/tmp/a.png"], "index": 3, "report": "full" }),
        );
        assert_eq!(kept, live);
        assert_eq!(
            kept.as_ref().map(|kept| &kept["paths"]),
            Some(&json!(["/tmp/a.png"]))
        );
        assert_eq!(kept.as_ref().map(|kept| &kept["index"]), Some(&json!(3)));

        let (_, drive) = kept_while_running_and_once_finished(
            "mcp__sikemux-tools__browser_drive",
            json!({ "script": "return browser.tabs()" }),
        );
        assert_eq!(drive, Some(json!({ "script": "return browser.tabs()" })));
    }

    #[test]
    fn keeps_the_arguments_an_agent_puts_beside_the_server_and_tool() {
        let (_, kept) = kept_while_running_and_once_finished(
            "mcp__sikemux-tools__browser_navigate",
            json!({ "server": "sikemux-tools", "tool": "browser_navigate", "arguments": { "url": "https://a.dev" } }),
        );
        assert_eq!(
            kept.map(|kept| kept["arguments"].clone()),
            Some(json!({ "url": "https://a.dev" }))
        );
    }
}

fn row_of(title: &str, kind: Option<&str>, input: Value) -> sikemux_view::chat::ToolRow {
    let mut raw = json!({ "toolCallId": "t1", "title": title, "rawInput": input });
    if let Some(kind) = kind {
        raw["kind"] = json!(kind);
    }
    *tools::call(raw.as_object().unwrap()).row
}

fn titled(title: &str) -> sikemux_view::chat::ToolRow {
    row_of(title, None, json!({}))
}

#[test]
fn an_mcp_call_says_its_tools_first_word_and_what_it_was_given_with_the_server_after() {
    let row = row_of(
        "mcp__linear__create_issue",
        Some("fetch_custom"),
        json!({ "title": "Rows use underscores", "body": "a\nb" }),
    );
    assert_eq!(row.action, sikemux_view::chat::ToolAction::Mcp);
    assert_eq!(row.server.as_deref(), Some("linear"));
    assert_eq!(row.verb.as_deref(), Some("create"));
    assert_eq!(row.target, "Rows use underscores");
    assert_eq!(row.detail.as_deref(), Some("linear"));
    assert_eq!(row.icon.as_deref(), Some("linear"));
    let nested = titled("mcp__server__nested__tool");
    assert_eq!(
        (nested.verb.as_deref(), nested.target.as_str()),
        (Some("nested"), "tool")
    );
    assert_eq!(titled("mcp__half").server, None);
}

#[test]
fn a_running_call_says_what_it_does_while_that_fits_its_line() {
    assert_eq!(
        titled("mcp__github__list_pulls\nmore").activity.as_deref(),
        Some("list pulls")
    );
    assert_eq!(titled("   ").activity, None);
    assert_eq!(titled(&"a".repeat(41)).activity, None);
    assert_eq!(titled(&"a".repeat(40)).activity, Some("a".repeat(40)));
    assert_eq!(row_of("cat x", Some("read"), json!({})).activity, None);
}

#[test]
fn an_unknown_tool_is_called_by_the_first_word_of_its_title() {
    assert_eq!(
        titled("WebSearch(query)").verb.as_deref(),
        Some("websearch")
    );
    assert_eq!(
        titled("Averyveryverylongtoolname").verb.as_deref(),
        Some("averyveryver")
    );
    assert_eq!(row_of("Read", Some("read"), json!({})).verb, None);
}

#[test]
fn a_target_shortens_a_path_and_keeps_commands_pages_and_words() {
    assert_eq!(titled("/work/demo/src/main.rs").target, "main.rs");
    assert_eq!(titled("cat src/main.rs").target, "cat src/main.rs");
    assert_eq!(
        titled("https://example.com/a/b").target,
        "https://example.com/a/b"
    );
    assert_eq!(titled("Read").target, "Read");
    assert_eq!(titled("  src/lib.rs  \nsecond").target, "lib.rs");
    assert_eq!(titled("/").target, "/");
}

#[test]
fn our_tools_say_what_they_did_to_what() {
    let navigate = |input: Value, title: &str| row_of(title, Some("other"), input);
    let title = "mcp__sikemux-tools__browser_navigate";
    let row = navigate(
        json!({ "url": "https://github.com/nodelike/sikemux" }),
        title,
    );
    assert_eq!(row.verb.as_deref(), Some("open"));
    assert_eq!(row.target, "https://github.com/nodelike/sikemux");
    assert_eq!(row.detail, None);
    assert_eq!(row.path, None);
    assert_eq!(navigate(json!({ "go": "back" }), title).target, "back");

    let click = |input: Value| row_of("mcp__sikemux-tools__browser_click", None, input);
    let row = click(json!({ "text": "Sign in", "role": "button" }));
    assert_eq!(
        (row.target.as_str(), row.detail.as_deref()),
        ("“Sign in”", Some("button"))
    );
    assert_eq!(click(json!({ "index": 0 })).target, "element 0");
    assert_eq!(click(json!({})).target, "");

    for title in [
        "sikemux-tools.browser_navigate",
        "sikemux-tools/browser_navigate",
        "browser_navigate",
    ] {
        assert_eq!(
            navigate(json!({ "url": "https://a.dev" }), title)
                .verb
                .as_deref(),
            Some("open")
        );
    }
    let nested = json!({ "server": "sikemux-tools", "tool": "browser_navigate", "arguments": { "url": "https://a.dev" } });
    assert_eq!(navigate(nested, title).target, "https://a.dev");
    assert_eq!(
        navigate(
            json!({ "url": "https://a.dev" }),
            "sikemux-tools/browser_navigate"
        )
        .path,
        None
    );
}

#[test]
fn our_tools_show_paths_by_name_lists_joined_or_counted_and_waits_as_durations() {
    let upload = row_of(
        "mcp__sikemux-tools__browser_upload",
        None,
        json!({ "paths": ["/tmp/a.png", "/tmp/b.pdf"] }),
    );
    assert_eq!(upload.target, "a.png, b.pdf");
    let drive = row_of(
        "mcp__sikemux-tools__browser_drive",
        None,
        json!({ "script": "return browser.tabs()" }),
    );
    assert_eq!(drive.target, "return browser.tabs()");
    assert_eq!(
        row_of("mcp__sikemux-tools__browser_screenshot", None, json!({})).target,
        ""
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser_wait",
            None,
            json!({ "ms": 4000 })
        )
        .target,
        "4s"
    );
}

#[test]
fn our_tools_say_what_they_are_doing_while_they_run() {
    let navigate = |url: String| {
        row_of(
            "mcp__sikemux-tools__browser_navigate",
            None,
            json!({ "url": url }),
        )
    };
    assert_eq!(
        navigate("https://a.dev".into()).activity.as_deref(),
        Some("open https://a.dev")
    );
    assert_eq!(
        navigate(format!("https://a.dev/{}", "x".repeat(40)))
            .activity
            .as_deref(),
        Some("open")
    );
}

#[test]
fn a_plugins_tool_wears_its_plugin() {
    let logs = row_of(
        "mcp__sikemux-tools__signoz_logs",
        None,
        json!({ "service": "api", "text": "timeout" }),
    );
    assert_eq!(
        (
            logs.verb.as_deref(),
            logs.target.as_str(),
            logs.detail.as_deref(),
            logs.plugin.as_deref()
        ),
        (
            Some("logs"),
            "api",
            Some("“timeout”"),
            Some("sikemux.signoz")
        )
    );
}

#[test]
fn bitbucket_and_sibling_plugin_tools_keep_targets_when_optional_args_are_omitted() {
    let bb = |input: Value| row_of("mcp__sikemux-tools__bitbucket", Some("other"), input);

    let pulls = bb(json!({ "action": "pulls" }));
    assert_eq!(
        (
            pulls.verb.as_deref(),
            pulls.target.as_str(),
            pulls.detail.as_deref(),
            pulls.plugin.as_deref()
        ),
        (
            Some("list"),
            "pull requests",
            None,
            Some("sikemux.bitbucket")
        )
    );

    let named_pulls = bb(json!({ "action": "pulls", "name": "api", "state": "open" }));
    assert_eq!(
        (named_pulls.target.as_str(), named_pulls.detail.as_deref()),
        ("api pull requests", Some("open"))
    );

    let diff = bb(json!({ "action": "pull_files", "number": 123 }));
    assert_eq!(
        (
            diff.verb.as_deref(),
            diff.target.as_str(),
            diff.plugin.as_deref()
        ),
        (Some("diff"), "PR #123", Some("sikemux.bitbucket"))
    );

    let named_diff = bb(json!({
        "action": "pull_files",
        "name": "api",
        "number": 123,
        "paths": ["src/main.rs"]
    }));
    assert_eq!(
        (named_diff.target.as_str(), named_diff.detail.as_deref()),
        ("api#123", Some("main.rs"))
    );

    let pipelines = bb(json!({ "action": "pipelines", "branch": "main" }));
    assert_eq!(
        (
            pipelines.verb.as_deref(),
            pipelines.target.as_str(),
            pipelines.detail.as_deref()
        ),
        (Some("list"), "pipelines", Some("main"))
    );

    assert_eq!(
        bb(json!({ "action": "pull", "number": 42 })).target,
        "PR #42"
    );
    assert_eq!(
        bb(json!({ "action": "comments", "number": 42 })).target,
        "comments on #42"
    );
    assert_eq!(
        bb(json!({ "action": "comment", "number": 42, "body": "LGTM" })).target,
        "on #42"
    );
    assert_eq!(bb(json!({ "action": "issues" })).target, "issues");
    assert_eq!(
        bb(json!({ "action": "review", "number": 42, "event": "APPROVE" })).target,
        "PR #42"
    );
    assert_eq!(
        bb(json!({ "action": "edit_pull", "number": 42 })).target,
        "PR #42"
    );
    assert_eq!(
        bb(json!({ "action": "merge", "number": 42, "sha": "abc" })).target,
        "PR #42"
    );
    assert_eq!(
        bb(json!({ "action": "decline", "number": 42, "state": "closed" })).target,
        "PR #42"
    );
    assert_eq!(
        bb(json!({ "action": "issue_state", "number": 7, "state": "closed" })).target,
        "issue #7 to closed"
    );

    assert_eq!(
        row_of(
            "mcp__sikemux-tools__signoz",
            Some("other"),
            json!({ "action": "fields" }),
        )
        .target,
        "all fields"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__gitlab",
            Some("other"),
            json!({ "action": "mr_files", "number": 9 }),
        )
        .target,
        "MR !9"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__forgejo",
            Some("other"),
            json!({ "action": "pulls" }),
        )
        .target,
        "pull requests"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__slack",
            Some("other"),
            json!({ "action": "thread" }),
        )
        .target,
        "thread"
    );
}

#[test]
fn a_row_opens_the_file_the_call_reported_or_the_one_its_title_names() {
    let reported = |path: &str| {
        let raw = json!({ "toolCallId": "t1", "title": "Read", "locations": [{ "path": path, "line": 12 }] });
        tools::call(raw.as_object().unwrap()).row.path.clone()
    };
    assert_eq!(reported("/a/b.ts").as_deref(), Some("/a/b.ts:12"));
    assert_eq!(titled("src/app.tsx").path.as_deref(), Some("src/app.tsx"));
    assert_eq!(titled("cat src/app.tsx").path, None);
    assert_eq!(titled("https://example.com/x").path, None);
    assert_eq!(titled("Read").path, None);
}

#[test]
fn an_answer_followed_by_a_wait_and_a_short_message_stays_out_of_the_fold() {
    let answer = "That's a shortcut for the chat's scope. It duplicates two other controls, so I'd remove it.";
    let mut chat = Chat::new();
    chat.prompt(json!({ "text": "what does it do?", "paths": [] }))
        .turn_started()
        .update(say("agent_thought_chunk", "Looking at the control."))
        .update(chunk(answer, "m1"))
        .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "wait-1", "title": "Wait for checks", "status": "in_progress" }))
        .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "wait-1", "status": "completed" }))
        .update(chunk("Checks still running.", "m2"))
        .turn_completed(Some("end_turn"));
    let shown: Vec<String> = chat
        .rows()
        .iter()
        .filter_map(|row| row.fold.as_ref().map(|fold| (row, fold.from as usize)))
        .flat_map(|(row, from)| {
            row.parts
                .iter()
                .skip(from)
                .filter_map(|part| match part {
                    ChatPart::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        shown,
        vec![answer.to_owned(), "Checks still running.".to_owned()]
    );
}

/// @Saikawa's turn on 24 Nov: thinking, one message to the agent that asked, and a closing dash.
#[test]
fn a_turn_that_ends_on_a_message_to_another_agent_folds_around_it() {
    let turn = |sends: &[&str], stop: &str| {
        let mut chat = Chat::running();
        chat.update(say(
            "agent_thought_chunk",
            "Here's the character count check for the draft: ",
        ))
        .update(say(
            "agent_thought_chunk",
            "Ranking focuses on performance and cost.",
        ));
        for (index, text) in sends.iter().enumerate() {
            let id = format!("call_{index}");
            let input = json!({ "text": text, "to": "agent-d05bd3a205564860ac6acba8dd6763df", "toolSummary": "Send ranking" });
            chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": id, "name": "mcp_sikemux-tools_agent_send", "title": "mcp__sikemux-tools__agent_send", "kind": "other", "status": "in_progress", "args": input, "rawInput": input }))
                .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "name": "mcp_sikemux-tools_agent_send", "title": "mcp__sikemux-tools__agent_send", "status": "completed", "args": input, "rawInput": input }))
                .update(say("agent_thought_chunk", "Sent."));
        }
        chat.update(say("agent_message_chunk", "-"))
            .turn_completed(Some(stop));
        chat.rows()
    };
    let view = |rows: &[ChatMessage]| -> Vec<String> {
        rows.iter()
            .flat_map(|row| {
                (row.parts.iter().enumerate()).filter(|(at, _)| {
                    (row.fold.as_ref()).is_none_or(|fold| fold.shown.contains(&(*at as u64)))
                })
            })
            .map(|(_, part)| match part {
                ChatPart::Thought { .. } => "thought".into(),
                ChatPart::Tool { sent, .. } => serde_json::to_string(sent).unwrap(),
                other => panic!("unexpected part {other:?}"),
            })
            .collect()
    };
    let shown = view(&turn(
        &["Ranking:\n1. Leading-edge quad", "Told Mira"],
        "end_turn",
    ));
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(shown[0].contains("Leading-edge quad"), "{shown:?}");
    assert!(shown[1].contains("Told Mira"), "{shown:?}");
    let fold = turn(&["Ranking"], "end_turn")[0].fold.clone();
    assert_eq!(fold.map(|fold| (fold.calls, fold.thought)), Some((0, true)));

    assert_eq!(view(&turn(&[], "end_turn")), Vec::<String>::new());
    let stopped = turn(&[], "cancelled");
    assert_eq!(view(&stopped), Vec::<String>::new());
    let fold = stopped[0].fold.as_ref();
    assert_eq!(fold.map(|fold| fold.stopped), Some(true));
}

#[test]
fn a_failed_call_folds_with_the_rest_of_a_turns_work() {
    for (closing, stop) in [
        ("The state lives in stream.rs.", "end_turn"),
        ("-", "cancelled"),
    ] {
        let mut chat = Chat::running();
        chat.update(say(
            "agent_thought_chunk",
            "Reading where the state is kept.",
        ));
        for (id, status) in [("t1", "failed"), ("t2", "completed"), ("t3", "failed")] {
            chat.update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "title": "Read working_state.rs",
                "kind": "read",
                "status": status,
                "rawOutput": "File does not exist."
            }));
        }
        chat.update(say("agent_message_chunk", closing))
            .turn_completed(Some(stop));
        let rows = chat.rows();
        let failed = (rows.iter().flat_map(|row| &row.parts)).filter(|part| {
            matches!(
                part,
                ChatPart::Tool {
                    failure: Some(_),
                    ..
                }
            )
        });
        assert_eq!(failed.count(), 2);
        assert_eq!(bare_work(&rows), Vec::<&str>::new(), "after {stop}");
        assert_eq!(rows[0].fold.as_ref().map(|fold| fold.calls), Some(3));
    }
}

#[test]
fn worker_page_notices_are_ignored_in_parent_transcript() {
    let legacy_worker_page = json!({
        "sessionUpdate": "agent_notice",
        "severity": "info",
        "title": "Page shown",
        "workerPage": {
            "id": "a1b2c3d4e5f60718293a4b5c6d7e8f90",
            "title": "Per-Project IA Review: Playbook vs Project Home",
            "agentId": "agent-hannes",
            "name": "Hannes",
        },
    });
    let mut chat = Chat::new();
    chat.prompt(json!({ "text": "check the IA review", "paths": [] }))
        .turn_started()
        .update(legacy_worker_page.clone())
        .update(chunk("Asked @Hannes.", "m1"))
        .turn_completed(Some("end_turn"))
        .update(legacy_worker_page);

    let notices: Vec<String> = chat
        .rows()
        .iter()
        .flat_map(|row| &row.parts)
        .filter_map(|part| match part {
            ChatPart::AgentNotice { notice, .. } => Some(notice.title.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notices.is_empty(),
        "legacy workerPage notices must not render: {notices:?}"
    );
}

/// A client's copy of the rows after `changes`.
fn take(held: &mut Vec<Value>, changes: &[ChatChange]) {
    let at = |held: &[Value], id: &str| held.iter().position(|row| row["id"] == id);
    for change in changes {
        match change {
            ChatChange::Row { row, .. } => match at(held, &row.id) {
                Some(at) => held[at] = json!(row),
                None => held.push(json!(row)),
            },
            ChatChange::Set { row, set, .. } => {
                let at = at(held, row).expect("a held row");
                for (field, value) in set.as_object().expect("fields") {
                    held[at][field] = value.clone();
                }
            }
            ChatChange::Part { row, part, .. } => {
                let at = at(held, row).expect("a held row");
                let parts = held[at]["parts"].as_array_mut().expect("parts");
                match parts.iter().position(|held| held["id"] == part.id()) {
                    Some(at) => parts[at] = json!(part),
                    None => parts.push(json!(part)),
                }
            }
            ChatChange::Text { .. } => panic!("the test writes no text on to a part"),
            _ => {}
        }
    }
}

#[test]
fn a_page_shown_again_keeps_one_card_where_it_was_last_shown() {
    let page = "5dc71c02819c4ba09f523e337eb87c0b";
    let lead_shows = |chat: &mut Chat, call: &str| {
        let shown = json!({ "page": { "id": page, "title": "Should we use BAML?" } });
        chat.update(json!({ "sessionUpdate": "tool_call", "toolCallId": call, "title": "mcp__sikemux-tools__page_show", "status": "in_progress" }))
            .update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": call,
                "status": "completed",
                "rawOutput": shown.to_string(),
            }));
    };
    let cards = |rows: &[Value]| -> Vec<String> {
        (rows.iter())
            .flat_map(|row| row["parts"].as_array().into_iter().flatten())
            .filter(|part| !part["page"].is_null())
            .map(|part| part["id"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let mut chat = Chat::new();
    let mut held = Vec::new();
    let mut seen = Vec::new();
    chat.prompt(json!({ "text": "should we use it?", "paths": [] }));
    for (turn, call) in ["page-1", "page-2"].into_iter().enumerate() {
        chat.turn_started();
        lead_shows(&mut chat, call);
        chat.update(chunk("Here it is.", &format!("told-{turn}")))
            .turn_completed(Some("end_turn"));
        take(&mut held, &chat.flush());
        seen.push(cards(&held));
    }
    for cards in &seen {
        assert_eq!(cards.len(), 1, "{seen:?}");
    }
    assert!(
        seen.is_sorted_by(|before, after| before != after),
        "{seen:?}"
    );
    let rows: Vec<Value> = chat.rows().iter().map(|row| json!(row)).collect();
    let parts =
        |rows: &[Value]| -> Vec<Value> { rows.iter().map(|row| row["parts"].clone()).collect() };
    assert_eq!(parts(&held), parts(&rows));
}

#[test]
fn pages_shown_during_a_turn_stay_out_of_its_fold() {
    let page = json!({ "id": "0123456789abcdef0123456789abcdef", "title": "Revenue" });
    let mut chat = Chat::new();
    chat.prompt(json!({ "text": "is the gap right?", "paths": [] }))
        .turn_started()
        .update(say("agent_thought_chunk", "Checking the bar."))
        .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "page-1", "title": "mcp__sikemux-tools__page_show", "status": "in_progress" }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "page-1",
            "status": "completed",
            "rawOutput": json!({ "page": page, "note": "shown" }).to_string(),
        }))
        .update(json!({ "sessionUpdate": "tool_call", "toolCallId": "send-1", "title": "agent_send", "status": "in_progress" }))
        .update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "send-1", "status": "completed" }))
        .update(chunk("The gap above the tabs is 5 pt.", "m1"))
        .turn_completed(Some("end_turn"));
    let rows = chat.rows();
    let folded: Vec<_> = rows
        .iter()
        .filter_map(|row| Some((row, row.fold.as_ref()?)))
        .collect();
    assert!(!folded.is_empty(), "the turn folds");
    let mut pages = Vec::new();
    for (row, fold) in folded {
        for at in &fold.shown {
            if let ChatPart::Tool {
                page: Some(page), ..
            } = &row.parts[*at as usize]
            {
                pages.push(page.title.clone());
            }
        }
    }
    assert_eq!(pages, vec!["Revenue"]);
}

#[test]
fn a_sign_in_card_stays_in_view_where_it_was_last_asked() {
    let ask = |id: &str| {
        crate::update::sign_in_notice(sikemux_view::chat::SignInCard {
            id: id.into(),
            agent_id: "agent-lead".into(),
            name: "Chief".into(),
            why: "push the update".into(),
            connectors: vec![sikemux_view::chat::SignInConnector {
                id: "sikemux.aws".into(),
                name: "AWS".into(),
                state: sikemux_view::chat::SignInState::Waiting,
            }],
            harnesses: Vec::new(),
            skipped: false,
        })
    };
    let in_view = |chat: &mut Chat| -> Vec<String> {
        (chat.rows().iter())
            .flat_map(|row| {
                (row.parts.iter().enumerate()).filter(|(at, _)| {
                    (row.fold.as_ref()).is_none_or(|fold| fold.shown.contains(&(*at as u64)))
                })
            })
            .filter_map(|(_, part)| match part {
                ChatPart::AgentNotice { notice, .. } => {
                    notice.sign_in.as_ref().map(|card| card.id.clone())
                }
                _ => None,
            })
            .collect()
    };
    let mut chat = Chat::new();
    for (turn, card) in ["first", "second"].into_iter().enumerate() {
        chat.prompt(json!({ "text": "push it", "paths": [] }))
            .turn_started()
            .update(say("agent_thought_chunk", "AWS signed out."))
            .update(ask(card))
            .update(chunk("Waiting on you.", &format!("m{turn}")))
            .turn_completed(Some("end_turn"));
        assert_eq!(in_view(&mut chat), [card]);
    }
}

mod window {
    use super::*;

    /// A turn: the person's prompt, then the agent's answer of `answer`.
    fn turn(chat: &mut Chat, n: usize, answer: &str) -> (u64, u64) {
        let asked = chat.index;
        chat.prompt(json!({ "text": format!("ask {n}"), "paths": [] }));
        chat.turn_started();
        let answered = chat.index;
        chat.update(chunk(answer, &format!("a{n}")));
        chat.turn_completed(Some("end_turn"));
        (asked, answered)
    }

    fn said(row: &ChatMessage) -> String {
        row.parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn sent_bytes(rows: &[ChatMessage]) -> usize {
        rows.iter()
            .map(|row| serde_json::to_vec(row).unwrap().len())
            .sum()
    }

    #[test]
    fn every_row_a_client_is_sent_names_the_event_that_opened_it() {
        let mut chat = Chat::new();
        let (asked, answered) = turn(&mut chat, 0, "Hello");
        let changes = chat.flush();
        let streamed: Vec<&ChatMessage> = changes
            .iter()
            .filter_map(|change| match change {
                ChatChange::Row { row, .. } => Some(row),
                _ => None,
            })
            .collect();
        assert_eq!(
            streamed
                .iter()
                .map(|row| row.from_event)
                .collect::<Vec<_>>(),
            vec![Some(asked), Some(answered)]
        );
        let view = chat.view();
        assert_eq!(
            view.rows
                .iter()
                .map(|row| row.from_event)
                .collect::<Vec<_>>(),
            vec![Some(asked), Some(answered)]
        );
        let event = |kind, payload| ChatEvent { kind, payload };
        let events = [
            (
                asked,
                event(
                    ChatEventKind::Prompt,
                    json!({ "text": "ask 0", "paths": [] }),
                ),
            ),
            (
                answered,
                event(
                    ChatEventKind::SessionUpdate,
                    json!({ "sessionId": ROOT, "update": chunk("Hello", "a0") }),
                ),
            ),
        ];
        let page = chat.fold.page_of(
            &events,
            PageOf::Before(u64::MAX),
            PAGE_BYTES,
            None,
            None,
            None,
        );
        assert_eq!(
            page.rows
                .iter()
                .map(|row| row.from_event)
                .collect::<Vec<_>>(),
            vec![Some(asked), Some(answered)]
        );
    }

    #[test]
    fn a_client_opening_a_long_chat_is_sent_its_last_forty_turns() {
        let mut chat = Chat::new();
        for n in 0..50 {
            turn(&mut chat, n, "ok");
        }
        let view = chat.view();
        let asked = view
            .rows
            .iter()
            .filter(|row| row.role == ChatRole::User)
            .count();
        assert_eq!(asked, TAIL_TURNS);
        assert_eq!(view.older_before, view.rows[0].from_event);
        assert_eq!(view.rows[0].role, ChatRole::User);
    }

    #[test]
    fn the_window_stops_at_a_megabyte_of_the_json_it_sends_and_never_splits_a_row() {
        let mut chat = Chat::new();
        let long = "x".repeat(300 * 1024);
        for n in 0..10 {
            turn(&mut chat, n, &long);
        }
        let view = chat.view();
        let bytes = sent_bytes(&view.rows);
        assert!(bytes <= 1024 * 1024, "sent {bytes} bytes");
        let an_answer = serde_json::to_vec(view.rows.last().unwrap()).unwrap().len();
        assert!(
            bytes + an_answer > 1024 * 1024,
            "the window stopped early at {bytes} bytes"
        );
        assert_eq!(view.older_before, view.rows[0].from_event);
        assert_eq!(said(view.rows.last().unwrap()), long);
    }

    #[test]
    fn the_last_row_goes_whole_even_past_a_megabyte() {
        let mut chat = Chat::new();
        turn(&mut chat, 0, "short");
        let huge = "y".repeat(2 * 1024 * 1024);
        turn(&mut chat, 1, &huge);
        let view = chat.view();
        assert_eq!(view.rows.len(), 1);
        assert_eq!(said(&view.rows[0]), huge);
    }
}

/// The changes a real chat sends and the view they add up to, which `shared/chat/rows.test.ts`
/// applies, so the clients' applier and the fold cannot drift. Set `SIKEMUX_WRITE_VECTORS` to
/// write the file again after a change to what the fold sends.
#[test]
fn the_change_vector_is_current() {
    let mut chat = Chat::running();
    let mut steps = vec![chat.flush()];
    chat.prompt(json!({ "text": "Tidy the *rail*" }));
    steps.push(chat.flush());
    chat.update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "# Looking\n\nFirst " },
    }));
    steps.push(chat.flush());
    chat.update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "I read **it**." },
    }));
    steps.push(chat.flush());
    chat.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "t1",
        "title": "cargo test",
        "kind": "execute",
        "status": "in_progress",
        "rawInput": { "command": "cargo test" },
    }));
    steps.push(chat.flush());
    chat.update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "t1",
        "status": "completed",
    }));
    steps.push(chat.flush());
    chat.update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "All done, and the rail is tidy now." },
    }));
    steps.push(chat.flush());
    chat.turn_completed(Some("end_turn"));
    steps.push(chat.flush());
    let vector = serde_json::to_string_pretty(&json!({ "steps": steps, "view": chat.view() }))
        .expect("the vector writes");
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vectors/changes.json");
    if std::env::var_os("SIKEMUX_WRITE_VECTORS").is_some() {
        std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/vectors"))
            .expect("the folder is made");
        std::fs::write(path, format!("{vector}\n")).expect("the vector is written");
    }
    let kept = std::fs::read_to_string(path).expect("the vector is there");
    assert_eq!(
        kept.trim_end(),
        vector,
        "write it again with SIKEMUX_WRITE_VECTORS"
    );
}

#[test]
fn a_command_is_counted_by_what_it_does() {
    use sikemux_view::chat::ToolIntent;
    let intent = |command: &str| kinds::command_intent(command);
    assert_eq!(
        intent("sed -n 1,80p crates/a/lib.rs"),
        (ToolIntent::Read, Some("lib.rs".into()))
    );
    assert_eq!(
        intent("cd app && cat src/main.rs | head"),
        (ToolIntent::Read, Some("main.rs".into()))
    );
    assert_eq!(
        intent("rg -n 'rows.len()' tests/"),
        (ToolIntent::Search, Some("rows.len()".into()))
    );
    assert_eq!(
        intent("find . -name '*.rs'"),
        (ToolIntent::Search, Some("*.rs".into()))
    );
    assert_eq!(
        intent("ls mobile/app/test/"),
        (ToolIntent::List, Some("mobile/app/test/".into()))
    );
    assert_eq!(
        intent("RUST_LOG=1 cargo test -p sikemux-core").0,
        ToolIntent::Test
    );
    assert_eq!(intent("pnpm typecheck:android").0, ToolIntent::Build);
    assert_eq!(intent("git status --short").0, ToolIntent::Git);
    assert_eq!(intent("python page.py").0, ToolIntent::Run);
}

fn folded_shell_row(command: &str) -> sikemux_view::chat::ToolRow {
    let mut chat = Chat::running();
    chat.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "shell-1",
        "title": command,
        "kind": "execute",
        "status": "in_progress",
        "rawInput": { "command": command },
    }));
    chat.rows()
        .into_iter()
        .flat_map(|row| row.parts)
        .find_map(|part| match part {
            ChatPart::Tool { tool, .. } => Some(*tool.row),
            _ => None,
        })
        .expect("shell tool row")
}

#[test]
fn compound_command_prefers_primary_action_over_setup_and_inspection() {
    use sikemux_view::chat::ToolIntent;

    // Exact dogfood repro: 7-minute cargo clippy after export + git rev-parse + git grep.
    let repro = r#"export PATH="$PWD/scripts/bin:$PATH"; git rev-parse HEAD^{tree}; git grep "foo"; cargo clippy --workspace --all-targets"#;
    let row = folded_shell_row(repro);
    assert_eq!(row.verb.as_deref(), Some("build"));
    assert_eq!(row.icon.as_deref(), Some("cube"));
    assert_eq!(row.target, "cargo clippy");
    assert_eq!(row.detail.as_deref(), Some("and 2 more"));
    assert_eq!(row.intent, ToolIntent::Build);
    assert_eq!(row.activity.as_deref(), Some("build cargo clippy"));
    assert_eq!(row.within, None);

    // Other primary build/test/deploy/git commands beating setup and inspection.
    let cases = [
        (
            "cd server && git status && pnpm --filter web check",
            Some("build"),
            "web",
            Some("and 1 more"),
            ToolIntent::Build,
        ),
        (
            "export CI=1; git branch --show-current; npm run test",
            Some("test"),
            "npm",
            Some("and 1 more"),
            ToolIntent::Test,
        ),
        (
            "which python; ls tests; pytest -q",
            Some("test"),
            "pytest",
            Some("and 1 more"),
            ToolIntent::Test,
        ),
        (
            "pwd; git log -1; go test ./...",
            Some("test"),
            "go",
            Some("./... · and 1 more"),
            ToolIntent::Test,
        ),
        (
            "git rev-parse HEAD; xcodebuild -scheme App build",
            Some("build"),
            "xcodebuild",
            Some("App build · and 1 more"),
            ToolIntent::Build,
        ),
        (
            "cd mobile && git status && ./gradlew testDebugUnitTest",
            Some("test"),
            "gradlew",
            Some("testDebugUnitTest · and 1 more"),
            ToolIntent::Test,
        ),
        (
            "git rev-parse --short HEAD; docker build -t app:latest .",
            None,
            "docker build -t app:latest .",
            Some("and 1 more"),
            ToolIntent::Run,
        ),
        (
            "ls; make release",
            Some("build"),
            "make release",
            Some("and 1 more"),
            ToolIntent::Build,
        ),
        (
            "git status; gh pr checks 42; gh pr merge 42 --rebase --delete-branch",
            None,
            "gh pr merge 42 --rebase --delete-branch",
            Some("and 2 more"),
            ToolIntent::Run,
        ),
        (
            "git status && git push origin main",
            Some("push"),
            "origin main",
            Some("and 1 more"),
            ToolIntent::Git,
        ),
        (
            "git rev-parse HEAD && git rebase origin/main",
            Some("git"),
            "rebase origin/main",
            Some("and 1 more"),
            ToolIntent::Git,
        ),
        (
            "which rustc; cat main.rs; rustc main.rs",
            None,
            "rustc main.rs",
            Some("and 1 more"),
            ToolIntent::Run,
        ),
        (
            "cd ios && git status && swift build",
            Some("build"),
            "swift",
            Some("and 1 more"),
            ToolIntent::Build,
        ),
        (
            "export RUST_LOG=info; git rev-parse HEAD; cargo run --bin app",
            None,
            "cargo run --bin app",
            Some("and 1 more"),
            ToolIntent::Run,
        ),
    ];

    for (cmd, verb, target, detail, intent) in cases {
        let row = folded_shell_row(cmd);
        assert_eq!(row.verb.as_deref(), verb, "verb for: {cmd}");
        assert_eq!(row.target, target, "target for: {cmd}");
        assert_eq!(row.detail.as_deref(), detail, "detail for: {cmd}");
        assert_eq!(row.intent, intent, "intent for: {cmd}");
    }
}

#[test]
fn single_command_labels_stay_unchanged() {
    use sikemux_view::chat::ToolIntent;

    let clippy = folded_shell_row("cargo clippy --workspace --all-targets");
    assert_eq!(clippy.verb.as_deref(), Some("build"));
    assert_eq!(clippy.icon.as_deref(), Some("cube"));
    assert_eq!(clippy.target, "cargo clippy");
    assert_eq!(clippy.detail, None);
    assert_eq!(clippy.intent, ToolIntent::Build);

    let rev_parse = folded_shell_row("git rev-parse HEAD^{tree}");
    assert_eq!(rev_parse.verb.as_deref(), Some("git"));
    assert_eq!(rev_parse.icon.as_deref(), Some("git"));
    assert_eq!(rev_parse.target, "rev-parse HEAD^{tree}");
    assert_eq!(rev_parse.detail, None);
    assert_eq!(rev_parse.intent, ToolIntent::Git);

    let docker = folded_shell_row("docker build -t app .");
    assert_eq!(docker.verb, None);
    assert_eq!(docker.icon, None);
    assert_eq!(docker.target, "docker build -t app .");
    assert_eq!(docker.detail, None);
    assert_eq!(docker.intent, ToolIntent::Run);

    let search = folded_shell_row("rg -n 'rows.len()' tests/");
    assert_eq!(search.verb.as_deref(), Some("search"));
    assert_eq!(search.target, "rows.len()");
    assert_eq!(search.detail.as_deref(), Some("tests/"));
    assert_eq!(search.intent, ToolIntent::Search);
}

#[test]
fn compound_command_shell_syntax_edge_cases() {
    use sikemux_view::chat::ToolIntent;

    // Multiline chain with comment and line continuation.
    let multiline = r#"# prepare rust toolchain
export PATH="$PWD/scripts/bin:$PATH"
git rev-parse HEAD^{tree}
cargo clippy \
  --workspace --all-targets"#;
    let row = folded_shell_row(multiline);
    assert_eq!(row.verb.as_deref(), Some("build"));
    assert_eq!(row.target, "cargo clippy");
    assert_eq!(row.detail.as_deref(), Some("and 1 more"));

    // Heredoc body must not be parsed as shell commands.
    let heredoc = "cat <<'EOF' > /tmp/note.txt\ncargo test\nEOF\necho done";
    let row = folded_shell_row(heredoc);
    assert_eq!(row.target, "cat");
    assert_eq!(row.intent, ToolIntent::Read);
    assert_eq!(row.detail, None);

    let heredoc_then_build = "cat <<'EOF' > /tmp/note.txt\nhello; world\nEOF\ncargo clippy";
    let row = folded_shell_row(heredoc_then_build);
    assert_eq!(row.verb.as_deref(), Some("build"));
    assert_eq!(row.target, "cargo clippy");
    assert_eq!(row.detail.as_deref(), Some("and 1 more"));

    // Pipes count as one step and strip redirections like `2>&1`.
    let piped = folded_shell_row("cargo clippy --workspace 2>&1 | tail -n 50");
    assert_eq!(piped.verb.as_deref(), Some("build"));
    assert_eq!(piped.target, "cargo clippy");
    assert_eq!(piped.detail, None);

    // Trivial stdin feeder piped into a primary command.
    let fed = folded_shell_row("yes | pnpm build");
    assert_eq!(fed.verb.as_deref(), Some("build"));
    assert_eq!(fed.target, "pnpm");
    assert_eq!(fed.detail, None);

    // Subshells and brace groups unwrap cleanly.
    let subshell = folded_shell_row("(cd app && git status && cargo test -p sikemux-fold)");
    assert_eq!(subshell.verb.as_deref(), Some("test"));
    assert_eq!(subshell.target, "sikemux-fold");
    assert_eq!(subshell.detail.as_deref(), Some("and 1 more"));

    let piped_subshell = folded_shell_row("(cd app && cargo clippy --workspace) 2>&1 | tail -n 20");
    assert_eq!(piped_subshell.verb.as_deref(), Some("build"));
    assert_eq!(piped_subshell.target, "cargo clippy");
    assert_eq!(piped_subshell.detail, None);

    let braced = folded_shell_row("{ export FOO=1; cargo check; }");
    assert_eq!(braced.verb.as_deref(), Some("build"));
    assert_eq!(braced.target, "cargo check");
    assert_eq!(braced.detail, None);

    // Quoted strings containing `;`, `&&`, `||`, `|` must not split the command.
    let quoted_rg = folded_shell_row(r#"rg -n "foo; cargo test && bar || baz | qux" src/"#);
    assert_eq!(quoted_rg.verb.as_deref(), Some("search"));
    assert_eq!(quoted_rg.target, "foo; cargo test && bar || baz | qux");
    assert_eq!(quoted_rg.detail.as_deref(), Some("src/"));
    assert_eq!(quoted_rg.intent, ToolIntent::Search);

    let quoted_commit = folded_shell_row(r#"git commit -m "fix a && cargo test; c""#);
    assert_eq!(quoted_commit.verb.as_deref(), Some("commit"));
    assert_eq!(quoted_commit.target, "fix a && cargo test; c");
    assert_eq!(quoted_commit.detail, None);

    // Git global flags (`-C /repo`) still classify as inspection so cargo wins.
    let git_c = folded_shell_row("git -C /repo rev-parse HEAD; cargo test");
    assert_eq!(git_c.verb.as_deref(), Some("test"));
    assert_eq!(git_c.target, "cargo");
    assert_eq!(git_c.detail.as_deref(), Some("and 1 more"));

    // Version checks and setup/echo boilerplate do not inflate `and N more`.
    let version_setup = folded_shell_row(
        "export PATH=\"$PWD/scripts/bin:$PATH\"; rustc --version; cargo test && echo done",
    );
    assert_eq!(version_setup.verb.as_deref(), Some("test"));
    assert_eq!(version_setup.target, "cargo");
    assert_eq!(version_setup.detail, None);

    // Equal-priority inspection chain keeps the first step and counts the rest.
    let inspect_only = folded_shell_row("git status && git diff --stat");
    assert_eq!(inspect_only.verb.as_deref(), Some("git"));
    assert_eq!(inspect_only.target, "status");
    assert_eq!(inspect_only.detail.as_deref(), Some("and 1 more"));

    // Commands longer than the 240-char wire truncation limit still pick the primary step.
    let long_pattern = "a".repeat(220);
    let long_cmd = format!(
        "export PATH=\"$PWD/scripts/bin:$PATH\"; git rev-parse HEAD^{{tree}}; git grep \"{long_pattern}\" crates/; cargo clippy --workspace --all-targets"
    );
    assert!(long_cmd.len() > 240);
    let long_row = folded_shell_row(&long_cmd);
    assert_eq!(long_row.verb.as_deref(), Some("build"));
    assert_eq!(long_row.target, "cargo clippy");
    assert_eq!(long_row.detail.as_deref(), Some("and 2 more"));
    assert_eq!(long_row.intent, ToolIntent::Build);

    // Status-only tool_call_update preserves the full-command label derived on tool_call.
    let mut chat = Chat::running();
    chat.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "shell-done",
        "title": "Bash",
        "kind": "execute",
        "status": "in_progress",
        "rawInput": { "command": multiline },
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "shell-done",
        "status": "completed",
    }));
    let completed = folded_tools(&mut chat)
        .into_iter()
        .find(|tool| tool.tool_call_id == "shell-done")
        .expect("completed shell tool");
    assert_eq!(completed.row.verb.as_deref(), Some("build"));
    assert_eq!(completed.row.target, "cargo clippy");
    assert_eq!(completed.row.detail.as_deref(), Some("and 1 more"));
}

fn decided_line(decision: u64) -> DecidedLine {
    DecidedLine {
        project: "/p".into(),
        goal: Some(1),
        decision,
        text: "Inbox for shared links".into(),
        why: Some("they land untriaged".into()),
    }
}

fn decision_lines(chat: &mut Chat) -> Vec<AgentNotice> {
    (chat.rows().into_iter())
        .flat_map(|row| row.parts)
        .filter_map(|part| match part {
            ChatPart::AgentNotice { notice, .. }
                if notice.decided.is_some() || notice.overruled.is_some() =>
            {
                Some(notice)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_decision_overruled_before_its_turn_ends_shows_once_as_overruled() {
    let mut chat = Chat::running();
    chat.update(update::decided_notice(decided_line(1)));
    chat.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "I chose Inbox." } }));
    let overruled = OverruledDecision {
        project: "/p".into(),
        goal: Some(1),
        decision: 1,
        text: "Inbox for shared links".into(),
        rule: None,
        org: None,
        waiting: false,
        undone: false,
        still_kept: false,
        stopped_auto: false,
    };
    chat.update(update::overruled_notice("Overruled", overruled.clone()));
    chat.turn_completed(Some("end_turn"));
    let lines = decision_lines(&mut chat);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].decided, None);
    assert_eq!(lines[0].overruled, Some(Box::new(overruled)));
}

#[test]
fn a_decision_held_for_a_turn_that_fails_goes_under_its_reply() {
    let mut chat = Chat::running();
    chat.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "I chose Inbox." } }));
    chat.update(update::decided_notice(decided_line(1)));
    chat.error(json!({ "message": "Usage limit reached" }));
    let rows = chat.rows();
    let last = rows.last().expect("the reply");
    assert!(
        matches!(last.parts.last(), Some(ChatPart::AgentNotice { notice, .. }) if notice.decided == Some(decided_line(1))),
        "{:?}",
        last.parts
    );
}

#[test]
fn keeps_streaming_markdown_doc_warm_across_mid_turn_notices_until_tool_or_end() {
    let mut chat = Chat::running();
    chat.update(chunk("First paragraph.\n\n", "m1"));
    let _ = chat.flush();
    assert!(
        chat.fold.main.rows[0].sides[0].doc.is_some(),
        "initial streaming text opens a markdown doc"
    );

    chat.update(json!({
        "sessionUpdate": "async_task_spawned",
        "asyncTaskId": "task-1",
        "name": "cargo test",
        "taskType": "shell",
        "description": "Run tests",
        "canStop": true,
    }));
    chat.update(json!({
        "sessionUpdate": "async_task_state_update",
        "asyncTaskId": "task-1",
        "state": "completed",
    }));
    let _ = chat.flush();
    assert!(matches!(
        chat.fold.main.rows[0].msg.parts.last(),
        Some(ChatPart::Tasks { .. })
    ));
    assert!(
        chat.fold.main.rows[0].sides[0].doc.is_some(),
        "side.doc must stay warm across trailing Tasks part"
    );

    chat.update(update::overruled_notice(
        "Overruled",
        OverruledDecision {
            project: "/p".into(),
            goal: Some(1),
            decision: 2,
            text: "Test decision".into(),
            rule: None,
            org: None,
            waiting: false,
            undone: false,
            still_kept: false,
            stopped_auto: false,
        },
    ));
    let _ = chat.flush();
    assert!(matches!(
        chat.fold.main.rows[0].msg.parts.last(),
        Some(ChatPart::AgentNotice { .. })
    ));
    assert!(
        chat.fold.main.rows[0].sides[0].doc.is_some(),
        "side.doc must stay warm across trailing AgentNotice part"
    );

    chat.update(chunk("Second paragraph.", "m1"));
    let changes = chat.flush();
    assert!(
        chat.fold.main.rows[0].sides[0].doc.is_some(),
        "side.doc must remain warm after streaming past trailing notices"
    );
    let md_patches: Vec<&Value> = changes
        .iter()
        .filter_map(|change| match change {
            ChatChange::Text { md: Some(md), .. } => Some(md),
            _ => None,
        })
        .collect();
    assert_eq!(md_patches.len(), 1, "expected one incremental md patch");
    let patch_json = serde_json::to_string(md_patches[0]).expect("serialize patch");
    assert!(
        patch_json.contains("Second paragraph."),
        "patch should include newly streamed text: {patch_json}"
    );
    assert!(
        !patch_json.contains("First paragraph."),
        "incremental stream past notice must not re-parse and rebroadcast earlier paragraphs: {patch_json}"
    );

    chat.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "tool-1",
        "title": "Read file",
        "status": "in_progress",
    }));
    let _ = chat.flush();
    assert!(
        chat.fold.main.rows[0].sides[0].doc.is_none(),
        "side.doc should drop once a Tool part starts"
    );

    let mut ending = Chat::running();
    ending.update(chunk("Short answer.", "m2"));
    let _ = ending.flush();
    assert!(ending.fold.main.rows[0].sides[0].doc.is_some());
    ending.turn_completed(Some("end_turn"));
    let _ = ending.flush();
    assert!(
        ending.fold.main.rows[0].sides[0].doc.is_none(),
        "side.doc should drop once ended_at is set"
    );
}

#[test]
fn consecutive_silent_wakes_fold_into_one_team_run_with_clean_preview() {
    let mut chat = Chat::new();
    let mut at = 1_795_487_800_000u64;
    let mut tick = |chat: &mut Chat| {
        at += 1_000;
        chat.at(at);
    };
    let calm_wake = |line: &str| {
        json!({
            "paths": [],
            "text": format!(
                "<agent-message from=\"Sikemux\" agent-id=\"sikemux\" cli=\"sikemux\" note=\"Sent by Sikemux itself about agents you started, not by the person or another agent.\">\n{CALM_HEADING}\n{line}\n</agent-message>"
            )
        })
    };

    tick(&mut chat);
    chat.prompt(json!({ "text": "Keep an eye on @Kei." }))
        .turn_started()
        .update(chunk("-", "a0"))
        .turn_completed(Some("end_turn"));
    chat.flush();
    assert!(
        chat.fold.main.rows[1].msg.team.is_none(),
        "a silent reply to the person never opens a team fold"
    );

    tick(&mut chat);
    chat.prompt(calm_wake(
        "- @Kei: Landed \"First commit\" on main and origin/main.",
    ))
    .turn_started()
    .update(chunk("-", "a1"))
    .turn_completed(Some("end_turn"));
    chat.flush();

    tick(&mut chat);
    chat.prompt(calm_wake(
        "- @Kei: Landed \"Second commit\" on main and origin/main.",
    ))
    .turn_started()
    .update(json!({
        "sessionUpdate": "agent_thought_chunk",
        "messageId": "a2",
        "content": { "type": "text", "text": "Still working, staying quiet." }
    }))
    .update(chunk("-", "a2"))
    .turn_completed(Some("end_turn"));
    chat.flush();

    let run_rows = &chat.fold.main.rows[2..6];
    let run_id = run_rows[0]
        .msg
        .team
        .as_ref()
        .expect("first wake starts team run")
        .id
        .clone();
    for (offset, row) in run_rows.iter().enumerate() {
        let team = row
            .msg
            .team
            .as_ref()
            .unwrap_or_else(|| panic!("row {offset} should stay inside the team run"));
        assert_eq!(team.id, run_id);
        assert!(team.shown.is_empty());
        if offset + 1 < run_rows.len() {
            assert!(team.line.is_none());
        }
    }
    let line = run_rows
        .last()
        .and_then(|row| row.msg.team.as_ref())
        .and_then(|team| team.line.as_ref())
        .expect("last absorbed row carries TeamLine");
    assert_eq!(line.messages, 2);
    let latest = line.latest.as_ref().expect("latest update");
    assert_eq!(latest.name, "Sikemux");
    assert_eq!(
        latest.text,
        "@Kei: Landed \"Second commit\" on main and origin/main."
    );
    assert!(!latest
        .text
        .contains("How turns of agents you started ended"));

    tick(&mut chat);
    chat.prompt(calm_wake("- @Kei: finished its turn: \"All green.\""))
        .turn_started()
        .update(chunk("Closing @Kei now.", "a3"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    assert_eq!(
        chat.fold.main.rows[6]
            .msg
            .team
            .as_ref()
            .map(|team| team.id.as_str()),
        Some(run_id.as_str())
    );
    assert_eq!(
        chat.fold.main.rows[6]
            .msg
            .team
            .as_ref()
            .and_then(|team| team.line.as_ref())
            .map(|line| line.messages),
        Some(3)
    );
    assert!(
        chat.fold.main.rows[7].msg.team.is_none(),
        "an assistant row that actually speaks ends the team run"
    );
}

struct StubAgents {
    known: Vec<(String, String)>,
}

impl AgentBook for StubAgents {
    fn called(&self, named: &str) -> Option<(String, String)> {
        self.known
            .iter()
            .find(|(id, name)| id == named || name.eq_ignore_ascii_case(named))
            .cloned()
    }

    fn hired(&self, _task: &str) -> Option<(String, String)> {
        None
    }

    fn model(&self, _agent_id: &str) -> Option<String> {
        None
    }

    fn mention(&self, name: &str) -> Option<sikemux_view::chat::NamedAgent> {
        let (agent_id, canonical) = self.called(name)?;
        Some(sikemux_view::chat::NamedAgent {
            agent_id,
            name: canonical,
            cli: Some("antigravity".into()),
            face: None,
        })
    }
}

fn folded_tools(chat: &mut Chat) -> Vec<ToolCall> {
    chat.rows()
        .into_iter()
        .flat_map(|row| row.parts)
        .filter_map(|part| match part {
            ChatPart::Tool { tool, .. } => Some(tool),
            _ => None,
        })
        .collect()
}

#[test]
fn agent_tools_resolve_pills_across_aliases_gateway_calls_and_settled_outputs() {
    let book: Agents = std::sync::Arc::new(StubAgents {
        known: vec![
            ("agent-sho".into(), "Sho".into()),
            ("agent-toyohiro".into(), "Toyohiro".into()),
            ("agent-marketer".into(), "Marketer".into()),
        ],
    });

    // Direct MCP and unwrapped/wrapped gateway calls with agentId/agentIds aliases while in_progress.
    let mut live = Chat::running();
    live.fold.know_agents(book.clone());
    live.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "read-direct",
        "title": "mcp__sikemux-tools__agent_read",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentId": "agent-sho" }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "read-gateway",
        "name": "mcp_sikemux-tools_call",
        "title": "Run mcp_sikemux-tools_call",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "name": "agent_read", "arguments": { "agentId": "agent-toyohiro" } }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "close-ids",
        "title": "mcp__sikemux-tools__agent_close",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentIds": ["agent-sho", "agent-toyohiro"] }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "send-alias",
        "title": "mcp__sikemux-tools__agent_send",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "recipient": "agent-sho", "message": "Check status" }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "stop-alias",
        "title": "mcp__sikemux-tools__agent_stop",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentIds": ["agent-sho"] }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "wait-alias",
        "title": "mcp__sikemux-tools__agent_wait",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentIds": ["agent-sho", "agent-toyohiro"], "until": "done" }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "account-alias",
        "title": "mcp__sikemux-tools__agent_account",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentIds": ["agent-sho"], "account": "work" }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "hire-direct",
        "title": "mcp__sikemux-tools__agent_hire",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentId": "agent-marketer", "name": "Marketer", "role": "Growth" }
    }));

    let tools = folded_tools(&mut live);
    let by_id = |id: &str| {
        tools
            .iter()
            .find(|tool| tool.tool_call_id == id)
            .unwrap_or_else(|| panic!("missing tool {id}"))
    };

    assert_eq!(by_id("read-direct").row.verb.as_deref(), Some("read"));
    assert_eq!(by_id("read-direct").row.target, "@Sho");
    assert_eq!(by_id("read-direct").row.agents, vec!["agent-sho"]);

    assert_eq!(by_id("read-gateway").row.verb.as_deref(), Some("read"));
    assert_eq!(by_id("read-gateway").row.target, "@Toyohiro");
    assert_eq!(by_id("read-gateway").row.agents, vec!["agent-toyohiro"]);

    assert_eq!(by_id("close-ids").row.target, "@Sho, @Toyohiro");
    assert_eq!(
        by_id("close-ids").row.agents,
        vec!["agent-sho", "agent-toyohiro"]
    );

    assert_eq!(by_id("send-alias").row.target, "@Sho");
    assert_eq!(by_id("send-alias").row.agents, vec!["agent-sho"]);
    assert_eq!(
        by_id("send-alias").row.detail.as_deref(),
        Some("Check status")
    );

    assert_eq!(by_id("stop-alias").row.target, "@Sho");
    assert_eq!(by_id("stop-alias").row.agents, vec!["agent-sho"]);

    assert_eq!(by_id("wait-alias").row.target, "@Sho, @Toyohiro");
    assert_eq!(
        by_id("wait-alias").row.agents,
        vec!["agent-sho", "agent-toyohiro"]
    );

    assert_eq!(by_id("account-alias").row.target, "@Sho");
    assert_eq!(by_id("account-alias").row.agents, vec!["agent-sho"]);

    assert_eq!(by_id("hire-direct").row.target, "@Marketer");
    assert_eq!(by_id("hire-direct").row.agents, vec!["agent-marketer"]);
    assert_eq!(by_id("hire-direct").row.detail.as_deref(), Some("Growth"));

    let named_ids: Vec<String> = live
        .rows()
        .into_iter()
        .flat_map(|row| row.named)
        .map(|agent| agent.agent_id)
        .collect();
    assert!(named_ids.contains(&"agent-sho".to_owned()), "{named_ids:?}");
    assert!(
        named_ids.contains(&"agent-toyohiro".to_owned()),
        "{named_ids:?}"
    );
    assert!(
        named_ids.contains(&"agent-marketer".to_owned()),
        "{named_ids:?}"
    );

    // Settled outputs resolve pills even without an AgentBook (e.g., closed/evicted agents).
    let mut settled = Chat::running();
    settled
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "read-out",
            "title": "mcp__sikemux-tools__agent_read",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "agentId": "agent-sho" }
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "read-out",
            "status": "completed",
            "rawOutput": "{\"name\":\"@Sho\",\"agentId\":\"agent-sho\",\"turns\":[]}"
        }))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "close-out",
            "title": "mcp__sikemux-tools__agent_close",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "agentIds": ["agent-sho", "agent-toyohiro"] }
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "close-out",
            "status": "completed",
            "rawOutput": "{\"closed\":[\"@Sho\",\"@Toyohiro\"]}"
        }))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "spawn-out",
            "title": "mcp__sikemux-tools__agent_spawn",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "title": "Fix pills", "cli": "antigravity" }
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "spawn-out",
            "status": "completed",
            "rawOutput": "{\"name\":\"@Sho\",\"agentId\":\"agent-sho\",\"model\":\"gemini-4-neon\"}"
        }))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "send-out",
            "title": "mcp__sikemux-tools__agent_send",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "agentId": "agent-toyohiro", "text": "Update?" }
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "send-out",
            "status": "completed",
            "rawOutput": "{\"to\":\"@Toyohiro\",\"agentId\":\"agent-toyohiro\"}"
        }));

    let tools = folded_tools(&mut settled);
    let by_id = |id: &str| {
        tools
            .iter()
            .find(|tool| tool.tool_call_id == id)
            .unwrap_or_else(|| panic!("missing tool {id}"))
    };

    assert_eq!(by_id("read-out").row.target, "@Sho");
    assert_eq!(by_id("read-out").row.agents, vec!["agent-sho"]);

    assert_eq!(by_id("close-out").row.target, "@Sho, @Toyohiro");
    assert_eq!(
        by_id("close-out").row.agents,
        vec!["agent-sho", "agent-toyohiro"]
    );

    assert_eq!(by_id("spawn-out").row.target, "@Sho");
    assert_eq!(by_id("spawn-out").row.agents, vec!["agent-sho"]);
    assert_eq!(
        by_id("spawn-out").row.model.as_deref(),
        Some("gemini-4-neon")
    );

    assert_eq!(by_id("send-out").row.target, "@Toyohiro");
    assert_eq!(by_id("send-out").row.agents, vec!["agent-toyohiro"]);
}

#[test]
fn mixed_trigger_and_agent_message_turn_splits_and_folds_the_message() {
    let trigger = "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nNightly check\n\nCheck CI status.\n</agent-message>";
    let sikemux = format!(
        "<agent-message from=\"Sikemux\" agent-id=\"sikemux\" cli=\"sikemux\" note=\"Sent by Sikemux itself about agents you started, not by the person or another agent.\">\n{CALM_HEADING}\n- @Kei: Landed fix on main.\n</agent-message>"
    );

    let mut chat = Chat::new();
    chat.at(1_795_487_900_000)
        .prompt(json!({ "text": format!("{trigger}\n\n{sikemux}") }))
        .turn_started()
        .update(chunk("-", "a1"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 3);

    assert_eq!(rows[0].letters.len(), 1);
    assert_eq!(rows[0].letters[0].kind, LetterKind::Trigger);
    assert!(rows[0].letters[0].trigger.is_some());
    assert!(rows[0].team.is_none());
    assert_eq!(rows[0].sent_at, Some(1_795_487_900_000));

    assert_eq!(rows[1].letters.len(), 1);
    assert_eq!(rows[1].letters[0].kind, LetterKind::Message);
    assert_eq!(rows[1].letters[0].name, "Sikemux");
    assert_eq!(rows[1].sent_at, Some(1_795_487_900_000));
    assert_eq!(rows[1].from_event, rows[0].from_event);

    let team_id = rows[1]
        .team
        .as_ref()
        .expect("bundled @Sikemux message opens a team fold")
        .id
        .clone();
    assert_eq!(
        rows[2].team.as_ref().map(|team| team.id.as_str()),
        Some(team_id.as_str())
    );
    let line = rows[2]
        .team
        .as_ref()
        .and_then(|team| team.line.as_ref())
        .expect("silent reply carries TeamLine");
    assert_eq!(line.messages, 1);
    assert_eq!(
        line.latest.as_ref().map(|latest| latest.name.as_str()),
        Some("Sikemux")
    );

    chat.at(1_795_487_905_000)
        .prompt(json!({ "text": sikemux }))
        .turn_started()
        .update(chunk("All set.", "a2"))
        .turn_completed(Some("end_turn"))
        .update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{ "name": "review", "description": "Review changes" }]
        }));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].letters[0].kind, LetterKind::Trigger);
    assert!(rows[0].team.is_none());
    assert_eq!(
        rows[3].team.as_ref().map(|team| team.id.as_str()),
        Some(team_id.as_str())
    );
    assert_eq!(
        rows[3]
            .team
            .as_ref()
            .and_then(|team| team.line.as_ref())
            .map(|line| line.messages),
        Some(2)
    );
    assert!(rows[4].team.is_none());
}

#[test]
fn replayed_mixed_trigger_and_message_chunk_splits_and_stamps_both_rows() {
    let trigger = "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nWebhook\n\nInspect payload.\n</agent-message>";
    let sikemux = format!(
        "<agent-message from=\"Sikemux\" agent-id=\"sikemux\" cli=\"sikemux\">\n{CALM_HEADING}\n- @Sho: Done.\n</agent-message>"
    );

    let mut chat = Chat::new();
    chat.update(json!({
        "sessionUpdate": "user_message_chunk",
        "messageId": "replayed-1",
        "_meta": { "sikemux": { "at": 1_795_487_910_000u64 } },
        "content": { "type": "text", "text": format!("{trigger}\n\n{sikemux}") }
    }));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].letters.len(), 1);
    assert_eq!(rows[0].letters[0].kind, LetterKind::Trigger);
    assert!(rows[0].team.is_none());
    assert_eq!(rows[0].sent_at, Some(1_795_487_910_000));

    assert_eq!(rows[1].letters.len(), 1);
    assert_eq!(rows[1].letters[0].kind, LetterKind::Message);
    assert_eq!(rows[1].sent_at, Some(1_795_487_910_000));
    assert_eq!(rows[1].from_event, rows[0].from_event);
    let line = rows[1]
        .team
        .as_ref()
        .and_then(|team| team.line.as_ref())
        .expect("replayed @Sikemux message folds");
    assert_eq!(line.messages, 1);
}

#[test]
fn mixed_answer_or_message_turns_keep_answers_and_triggers_visible() {
    let answer = "<question-answer asker=\"@Chief\" asker-id=\"agent-chief\" question=\"Ship it?\">\nYes, go ahead.\n</question-answer>";
    let msg = "<agent-message from=\"Sikemux\" agent-id=\"sikemux\" cli=\"sikemux\">\n- @Kei: Done.\n</agent-message>";
    let trigger = "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nCron\n\nCheck deploy.\n</agent-message>";

    let mut chat = Chat::new();
    chat.prompt(json!({
        "text": format!("{answer}\n\n{msg}"),
        "paths": ["/tmp/proof.png"]
    }))
    .turn_started()
    .update(chunk("Shipping now.", "a1"))
    .turn_completed(Some("end_turn"))
    .prompt(json!({ "text": format!("{msg}\n\n{trigger}") }))
    .turn_started()
    .update(chunk("Checked.", "a2"))
    .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 6);

    assert_eq!(rows[0].letters.len(), 1);
    assert_eq!(rows[0].letters[0].kind, LetterKind::Answer);
    assert_eq!(rows[0].letters[0].text, "Yes, go ahead.");
    assert_eq!(rows[0].letters[0].attachments, vec!["/tmp/proof.png"]);
    assert!(rows[0].team.is_none());

    assert_eq!(rows[1].letters.len(), 1);
    assert_eq!(rows[1].letters[0].kind, LetterKind::Message);
    assert!(rows[1].attachments.is_empty());
    assert!(rows[1].team.is_some());

    assert_eq!(rows[3].letters.len(), 1);
    assert_eq!(rows[3].letters[0].kind, LetterKind::Message);
    assert!(rows[3].team.is_some());

    assert_eq!(rows[4].letters.len(), 1);
    assert_eq!(rows[4].letters[0].kind, LetterKind::Trigger);
    assert!(rows[4].team.is_none());
}

#[test]
fn pure_trigger_pure_message_and_plain_user_turns_keep_single_row_behavior() {
    let trigger = "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nMorning\n\nCheck board.\n</agent-message>";
    let msg = "<agent-message from=\"Otter\" agent-id=\"agent-otter\" cli=\"claude\">\nReady for review.\n</agent-message>";

    let mut chat = Chat::new();
    chat.prompt(json!({ "text": trigger }))
        .turn_started()
        .update(chunk("Checked board.", "a1"))
        .turn_completed(Some("end_turn"))
        .prompt(json!({ "text": msg }))
        .turn_started()
        .update(chunk("Reviewing.", "a2"))
        .turn_completed(Some("end_turn"))
        .prompt(json!({ "text": "Thanks!" }))
        .turn_started()
        .update(chunk("Anytime.", "a3"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 6);

    assert_eq!(rows[0].letters.len(), 1);
    assert_eq!(rows[0].letters[0].kind, LetterKind::Trigger);
    assert!(rows[0].team.is_none());

    assert_eq!(rows[2].letters.len(), 1);
    assert_eq!(rows[2].letters[0].kind, LetterKind::Message);
    assert!(rows[2].team.is_some());

    assert!(rows[4].letters.is_empty());
    assert!(rows[4].team.is_none());
}

#[test]
fn antigravity_update_steps_folds_into_plan_without_tool_row() {
    let steps_call = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "steps-1",
        "name": "update_steps",
        "title": "Run update_steps",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "steps": [
                { "title": "Inspect ACP adapter", "status": "done" },
                { "title": "Fix fold formatting", "status": "in_progress" },
                { "title": "Skip old workaround", "status": "skipped" },
                { "title": "Run regression checks", "status": "pending" }
            ]
        }
    });
    let steps_done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "steps-1",
        "status": "completed"
    });

    assert_eq!(
        plan_in(
            ChatEventKind::SessionUpdate,
            &json!({ "sessionId": "main", "update": steps_call }),
        ),
        Some(vec![
            PlanEntry {
                content: "Inspect ACP adapter".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::Completed,
            },
            PlanEntry {
                content: "Fix fold formatting".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::InProgress,
            },
            PlanEntry {
                content: "Skip old workaround".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::Completed,
            },
            PlanEntry {
                content: "Run regression checks".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::Pending,
            },
        ])
    );

    let mut chat = Chat::running();
    chat.update(steps_call).update(steps_done).update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "steps-2",
        "title": "Run update_steps",
        "kind": "other",
        "status": "completed",
        "rawInput": {
            "steps": [
                { "title": "Inspect ACP adapter", "status": "done" },
                { "title": "Fix fold formatting", "status": "done" }
            ]
        }
    }));

    assert!(folded_tools(&mut chat).is_empty());
    assert_eq!(
        chat.head().plan,
        Some(vec![
            PlanEntry {
                content: "Inspect ACP adapter".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::Completed,
            },
            PlanEntry {
                content: "Fix fold formatting".into(),
                priority: PlanPriority::Medium,
                status: PlanStatus::Completed,
            },
        ])
    );
}

#[test]
fn antigravity_native_acp_tools_and_run_prefix_render_cleanly() {
    use sikemux_view::chat::{ToolFamily, ToolIntent};
    let mut chat = Chat::running();
    chat.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sched-timer",
        "name": "schedule",
        "title": "Run schedule",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "DurationSeconds": 90,
            "Prompt": "Check Colab G4 provisioning status"
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sched-cron",
        "title": "Run schedule",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "CronExpression": "*/5 * * * *",
            "Prompt": "Poll build"
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "task-status",
        "name": "manage_task",
        "title": "Run manage_task",
        "kind": "other",
        "status": "completed",
        "rawInput": {
            "Action": "status",
            "TaskId": "e7806363-b130-48a5-a024-c0cb30fab0d9/task-10"
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "task-kill",
        "name": "manage_task",
        "title": "Run manage_task",
        "kind": "other",
        "status": "completed",
        "rawInput": {
            "Action": "kill",
            "TaskId": "e7806363-b130-48a5-a024-c0cb30fab0d9/task-10"
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub-list",
        "name": "manage_subagents",
        "title": "Run manage_subagents",
        "kind": "other",
        "status": "completed",
        "rawInput": { "Action": "list" }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ask-1",
        "name": "ask_question",
        "title": "Run ask_question",
        "kind": "other",
        "status": "completed",
        "rawInput": { "questions": [{ "question": "Ship now?", "options": ["Yes", "No"] }] }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "web-1",
        "name": "search_web",
        "title": "\"rust acp\" on Web",
        "kind": "search",
        "status": "completed",
        "rawInput": { "query": "rust acp" }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "generic-run",
        "title": "Run custom_acp_tool",
        "kind": "other",
        "status": "completed"
    }));

    let tools = folded_tools(&mut chat);
    let by_id = |id: &str| {
        tools
            .iter()
            .find(|tool| tool.tool_call_id == id)
            .unwrap_or_else(|| panic!("missing tool {id}"))
    };

    let timer = by_id("sched-timer");
    assert_eq!(timer.row.verb.as_deref(), Some("wait"));
    assert_eq!(timer.row.icon.as_deref(), Some("timer"));
    assert_eq!(timer.row.target, "1m 30s");
    assert_eq!(
        timer.row.detail.as_deref(),
        Some("Check Colab G4 provisioning status")
    );
    assert_eq!(timer.row.family, ToolFamily::Waiting);
    assert_eq!(timer.row.intent, ToolIntent::Wait);

    let cron = by_id("sched-cron");
    assert_eq!(cron.row.verb.as_deref(), Some("schedule"));
    assert_eq!(cron.row.icon.as_deref(), Some("timer"));
    assert_eq!(cron.row.target, "*/5 * * * *");
    assert_eq!(cron.row.detail.as_deref(), Some("Poll build"));

    let status = by_id("task-status");
    assert_eq!(status.row.verb.as_deref(), Some("check"));
    assert_eq!(status.row.target, "task-10");
    assert_eq!(status.row.family, ToolFamily::Waiting);

    let kill = by_id("task-kill");
    assert_eq!(kill.row.verb.as_deref(), Some("stop"));
    assert_eq!(kill.row.target, "task-10");
    assert_eq!(kill.row.family, ToolFamily::Shell);
    assert_eq!(kill.row.intent, ToolIntent::Stop);

    let sub_list = by_id("sub-list");
    assert_eq!(sub_list.row.verb.as_deref(), Some("list"));
    assert_eq!(sub_list.row.target, "subagents");
    assert_eq!(sub_list.row.family, ToolFamily::Agents);

    let ask = by_id("ask-1");
    assert_eq!(ask.row.verb.as_deref(), Some("ask"));
    assert_eq!(ask.row.target, "a question");
    assert_eq!(ask.row.family, ToolFamily::Housekeeping);

    let web = by_id("web-1");
    assert_eq!(web.row.verb.as_deref(), Some("search"));
    assert_eq!(web.row.target, "rust acp");
    assert_eq!(web.row.family, ToolFamily::Web);

    let generic = by_id("generic-run");
    assert_eq!(generic.row.verb.as_deref(), Some("run"));
    assert_eq!(generic.row.target, "custom_acp_tool");
    assert_eq!(generic.row.activity.as_deref(), Some("run custom_acp_tool"));
}

#[test]
fn remembered_and_decided_tool_calls_expand_full_text_instead_of_raw_json() {
    use sikemux_view::chat::RememberedKind;

    let vision = "Sikemux North Star Vision: A swarm of agents working and getting any kind of work done amidst the humans. Built for how frontier teams operate today, from a solo builder to a large organization, with one-second clarity for humans and autonomous agent swarms underneath.";
    let updated_vision = "Updated North Star Vision: Autonomous agent swarms working alongside humans across any kind of work, with zero hardcoded org charts or fixed lifecycles.";
    let decision_text = "Own folded tool details in core so Mac GPUI, iOS, Android, TUI, and Web Share all display the full remembered text consistently.";
    let decision_why = "Clients stay thin and never duplicate MCP argument parsing or boilerplate output stripping.";

    let mut chat = Chat::running();
    chat.update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "mem-add-direct",
        "title": "mcp__sikemux-tools__memory_add",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "kind": "knowledge",
            "text": vision,
            "pinned": true,
            "scope": "personal",
            "about": ["crates/sikemux-fold/src/tools.rs"]
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "mem-add-direct",
        "status": "completed",
        "rawOutput": "{\"note\":\"Kept as #135.\"}"
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "mem-add-gateway",
        "name": "mcp_sikemux-tools_call",
        "title": "Run mcp_sikemux-tools_call",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "name": "memory",
            "arguments": {
                "action": "add",
                "kind": "knowledge",
                "pinned": true,
                "text": vision
            }
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "mem-add-gateway",
        "status": "completed",
        "rawOutput": { "result": { "content": [{ "type": "text", "text": "{\"note\":\"Kept as #136.\"}" }] } }
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "mem-update-family",
        "title": "mcp__sikemux-tools__memory",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "action": "update",
            "id": 135,
            "text": updated_vision,
            "pinned": false
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "mem-update-family",
        "status": "completed",
        "rawOutput": "{\"id\":135}"
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "mem-update-gateway-note",
        "name": "mcp_sikemux-tools_call",
        "title": "Run mcp_sikemux-tools_call",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "name": "memory",
            "arguments": {
                "action": "update",
                "id": 135,
                "wrong": "said again"
            }
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "mem-update-gateway-note",
        "status": "completed",
        "rawOutput": "{\"id\":135,\"note\":\"Counted #135 as said again; the rule is unchanged\"}"
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "decide-direct",
        "title": "mcp__sikemux-tools__decide",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "text": decision_text,
            "why": decision_why,
            "pinned": true,
            "supersedes": 950
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "decide-direct",
        "status": "completed",
        "rawOutput": "{\"goal\":2939,\"note\":\"Decision #978 is kept on goal #2939.\"}"
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "decide-retire-gateway",
        "name": "mcp_sikemux-tools_call",
        "title": "Run mcp_sikemux-tools_call",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "name": "decide",
            "arguments": {
                "decision": 978,
                "retire": true
            }
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "decide-retire-gateway",
        "status": "completed",
        "rawOutput": "{\"goal\":2939,\"note\":\"Goal #2939's decision #978 is retired.\"}"
    }))
    .update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "mem-add-failed",
        "title": "mcp__sikemux-tools__memory_add",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "kind": "rule",
            "text": "Duplicate rule"
        }
    }))
    .update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "mem-add-failed",
        "status": "failed",
        "rawOutput": "Sikemux already keeps that, as #135"
    }));

    let view = chat.fold.view(false);
    let tool_part = |id: &str| {
        view.rows
            .iter()
            .flat_map(|row| row.parts.iter())
            .find_map(|part| match part {
                ChatPart::Tool { tool, output, .. } if tool.tool_call_id == id => {
                    Some((tool.clone(), output.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing tool part {id}"))
    };

    // 1. Direct memory_add keeps concise row and expands full remembered text + metadata.
    let (direct_tool, direct_out_summary) = tool_part("mem-add-direct");
    assert_eq!(direct_tool.row.verb.as_deref(), Some("remember"));
    assert!(direct_out_summary.is_some());
    let direct_detail = chat.fold.tool_detail("mem-add-direct").unwrap();
    let direct_rem = direct_detail.remembered.as_deref().unwrap();
    assert_eq!(direct_rem.id, Some(135));
    assert_eq!(direct_rem.kind, Some(RememberedKind::Knowledge));
    assert_eq!(direct_rem.text.as_deref(), Some(vision));
    assert_eq!(direct_rem.pinned, Some(true));
    assert_eq!(direct_rem.scope.as_deref(), Some("personal"));
    assert_eq!(direct_rem.about, vec!["crates/sikemux-fold/src/tools.rs"]);
    assert_eq!(direct_rem.note, None);
    let direct_text = &direct_detail.output.as_ref().unwrap().text;
    assert!(direct_text.contains(vision));
    assert!(direct_text.contains("#135 · knowledge · pinned · personal"));
    assert!(!direct_text.contains("{\"note\""));

    // 2. Gateway-wrapped mcp_sikemux-tools_call memory(action: "add") also expands full text.
    let (gw_tool, gw_out_summary) = tool_part("mem-add-gateway");
    assert_eq!(gw_tool.row.verb.as_deref(), Some("remember"));
    assert!(gw_out_summary.is_some());
    let gw_detail = chat.fold.tool_detail("mem-add-gateway").unwrap();
    let gw_rem = gw_detail.remembered.as_deref().unwrap();
    assert_eq!(gw_rem.id, Some(136));
    assert_eq!(gw_rem.kind, Some(RememberedKind::Knowledge));
    assert_eq!(gw_rem.text.as_deref(), Some(vision));
    assert_eq!(gw_rem.pinned, Some(true));
    assert_eq!(gw_rem.note, None);
    assert!(gw_detail.output.as_ref().unwrap().text.contains(vision));

    // 3. Family memory(action: "update") shows full updated text and unpinned state.
    let (upd_tool, upd_out_summary) = tool_part("mem-update-family");
    assert_eq!(upd_tool.row.verb.as_deref(), Some("update"));
    assert!(upd_out_summary.is_some());
    let upd_detail = chat.fold.tool_detail("mem-update-family").unwrap();
    let upd_rem = upd_detail.remembered.as_deref().unwrap();
    assert_eq!(upd_rem.id, Some(135));
    assert_eq!(upd_rem.text.as_deref(), Some(updated_vision));
    assert_eq!(upd_rem.pinned, Some(false));
    let upd_text = &upd_detail.output.as_ref().unwrap().text;
    assert!(upd_text.contains(updated_vision));
    assert!(upd_text.contains("#135 · unpinned"));

    // 4. Gateway memory(action: "update") keeps non-boilerplate note and wrong reason.
    let gw_upd_detail = chat.fold.tool_detail("mem-update-gateway-note").unwrap();
    let gw_upd_rem = gw_upd_detail.remembered.as_deref().unwrap();
    assert_eq!(gw_upd_rem.id, Some(135));
    assert_eq!(gw_upd_rem.wrong.as_deref(), Some("said again"));
    assert_eq!(
        gw_upd_rem.note.as_deref(),
        Some("Counted #135 as said again; the rule is unchanged")
    );

    // 5. Direct decide shows full decision text, why rationale, goal, pinned, and supersedes.
    let (dec_tool, dec_out_summary) = tool_part("decide-direct");
    assert_eq!(dec_tool.row.verb.as_deref(), Some("decide"));
    assert!(dec_out_summary.is_some());
    let dec_detail = chat.fold.tool_detail("decide-direct").unwrap();
    let dec_rem = dec_detail.remembered.as_deref().unwrap();
    assert_eq!(dec_rem.id, Some(978));
    assert_eq!(dec_rem.kind, Some(RememberedKind::Decision));
    assert_eq!(dec_rem.text.as_deref(), Some(decision_text));
    assert_eq!(dec_rem.why.as_deref(), Some(decision_why));
    assert_eq!(dec_rem.pinned, Some(true));
    assert_eq!(dec_rem.goal, Some(2939));
    assert_eq!(dec_rem.supersedes, Some(950));
    assert_eq!(dec_rem.note, None);
    let dec_text = &dec_detail.output.as_ref().unwrap().text;
    assert!(dec_text.contains(decision_text));
    assert!(dec_text.contains(decision_why));
    assert!(dec_text.contains("#978 · decision · pinned · goal #2939 · supersedes #950"));
    assert!(!dec_text.contains("{\"goal\""));

    // 6. Gateway decide(retire: true) surfaces retired metadata cleanly.
    let ret_detail = chat.fold.tool_detail("decide-retire-gateway").unwrap();
    let ret_rem = ret_detail.remembered.as_deref().unwrap();
    assert_eq!(ret_rem.id, Some(978));
    assert_eq!(ret_rem.kind, Some(RememberedKind::Decision));
    assert!(ret_rem.retired);
    assert_eq!(ret_rem.goal, Some(2939));
    assert_eq!(ret_rem.note, None);

    // 7. Failed memory_add keeps its real error output instead of a remembered card.
    let failed_detail = chat.fold.tool_detail("mem-add-failed").unwrap();
    assert!(failed_detail.remembered.is_none());
    assert_eq!(
        failed_detail.output.as_ref().unwrap().text,
        "Sikemux already keeps that, as #135"
    );

    // 8. Replay detail_of matches live fold for gateway-wrapped calls.
    let replay_raw = json!({
        "toolCallId": "replay-1",
        "name": "mcp_sikemux-tools_call",
        "title": "Run mcp_sikemux-tools_call",
        "kind": "other",
        "status": "completed",
        "rawInput": {
            "name": "memory",
            "arguments": {
                "action": "add",
                "kind": "knowledge",
                "pinned": true,
                "text": vision
            }
        },
        "rawOutput": "{\"note\":\"Kept as #135.\"}"
    });
    let replayed = detail_of(replay_raw.as_object().unwrap(), None);
    let replayed_rem = replayed.remembered.as_deref().unwrap();
    assert_eq!(replayed_rem.id, Some(135));
    assert_eq!(replayed_rem.text.as_deref(), Some(vision));
    assert!(replayed.output.as_ref().unwrap().text.contains(vision));
}

#[test]
fn artifacts_checked_downgrades_invalid_links_and_keeps_valid_ones() {
    let mut chat = Chat::new();
    chat.prompt(json!({ "text": "Turn 1" }));
    chat.turn_started();
    chat.update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {
            "type": "text",
            "text": "Earlier turn link: [Old](sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c)"
        }
    }));
    chat.turn_completed(Some("end_turn"));

    let from = chat.index;
    chat.prompt(json!({ "text": "Turn 2" }));
    chat.turn_started();
    chat.update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {
            "type": "text",
            "text": "See [Universal Work Detail UX](sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c), [Missing](sikemux://artifact/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa), and [Valid Spec](sikemux://artifact/3c1411e9eecb4b9899246cd917565466). Code `[x](sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c)` stays literal."
        }
    }));
    let until = chat.index;
    chat.turn_completed(Some("end_turn"));

    chat.event(
        ChatEventKind::ArtifactsChecked,
        json!({
            "from": from,
            "until": until,
            "invalid": [
                "sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c",
                "sikemux://artifact/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ]
        }),
    );

    let rows = chat.rows();
    let assistant_texts: Vec<&str> = rows
        .iter()
        .filter(|row| row.role == ChatRole::Assistant)
        .filter_map(|row| match row.parts.first() {
            Some(ChatPart::Text { text, .. }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_texts.len(), 2);
    // Earlier turn outside [from, until] is untouched.
    assert!(assistant_texts[0].contains("sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c"));
    // Checked turn downgrades both invalid links to plain labels, keeps valid link and inline code.
    assert_eq!(
        assistant_texts[1],
        "See Universal Work Detail UX, Missing, and [Valid Spec](sikemux://artifact/3c1411e9eecb4b9899246cd917565466). Code `[x](sikemux://artifact/3c1411e9eecb4b9899246cd917563a89c)` stays literal."
    );
}

#[test]
fn quiet_stretch_groups_six_background_wakes_and_absorbs_sikemux_mail() {
    let mut chat = Chat::new();
    let t0 = 1_795_488_600_000u64; // 21:30

    let trigger_msg = |title: &str, body: &str| {
        format!("<agent-message from=\"Trigger\" agent-id=\"trigger\">\n{title}\n\n{body}\n</agent-message>")
    };
    let mail_msg = |from: &str, id: &str, cli: &str, body: &str| {
        format!("<agent-message from=\"{from}\" agent-id=\"{id}\" cli=\"{cli}\">\n{body}\n</agent-message>")
    };
    let thought = |msg_id: &str, text: &str| {
        json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": msg_id,
            "content": { "type": "text", "text": text }
        })
    };
    let call_start = |id: &str, title: &str, input: Value| {
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": title,
            "kind": "other",
            "status": "in_progress",
            "rawInput": input
        })
    };
    let call_done = |id: &str, output: Value| {
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": "completed",
            "rawOutput": output
        })
    };

    // Preceding human turn (must NOT be absorbed into the background stretch).
    chat.at(t0 - 120_000)
        .prompt(json!({ "text": "Watch investor replies." }))
        .turn_started()
        .at(t0 - 115_000)
        .update(chunk("Watching Gmail for replies.", "h0"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 1 (20s): Trigger + thought + agent_spawn, silent `-`
    chat.at(t0)
        .prompt(json!({ "text": trigger_msg("Reply watcher (21:30 IST)", "Check Gmail.") }))
        .turn_started()
        .at(t0 + 2_000)
        .update(thought(
            "w1",
            "Scheduled trigger requires spawning a lightweight browser worker.",
        ))
        .at(t0 + 5_000)
        .update(call_start(
            "tc-1",
            "sikemux-tools__agent_spawn",
            json!({ "name": "Hantengu", "title": "browser worker" }),
        ))
        .at(t0 + 5_354)
        .update(call_done("tc-1", json!({ "ok": true })))
        .at(t0 + 20_000)
        .update(chunk("-", "w1"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 2 (13s): @Hantengu mail + agent_read, silent `-`
    let t1 = t0 + 60_000;
    chat.at(t1)
        .prompt(json!({ "text": mail_msg("@Hantengu", "agent-hantengu", "claude", "Signed in, reading the investor label") }))
        .turn_started()
        .at(t1 + 3_000)
        .update(call_start(
            "tc-2",
            "sikemux-tools__agent_read",
            json!({ "agent": "@Hantengu" }),
        ))
        .at(t1 + 3_900)
        .update(call_done("tc-2", json!({ "status": "working" })))
        .at(t1 + 13_000)
        .update(chunk("-", "w2"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 3 (20s): bundled @Hantengu mail + Trigger + agent_read, silent `-`
    let t2 = t0 + 90_000;
    let bundled = format!(
        "{}\n\n{}",
        mail_msg(
            "@Hantengu",
            "agent-hantengu",
            "claude",
            "3 replies since 16:00"
        ),
        trigger_msg("Check on @Hantengu", "Check status.")
    );
    chat.at(t2)
        .prompt(json!({ "text": bundled }))
        .turn_started()
        .at(t2 + 4_000)
        .update(call_start(
            "tc-3",
            "sikemux-tools__agent_read",
            json!({ "agent": "@Hantengu" }),
        ))
        .at(t2 + 5_100)
        .update(call_done("tc-3", json!({ "status": "done" })))
        .at(t2 + 20_000)
        .update(chunk("-", "w3"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 4 (11s): @Sikemux dash-only mail (no tools, no thought) -> absorbed, zero orphan TeamFold!
    let t3 = t0 + 120_000;
    chat.at(t3)
        .prompt(json!({
            "text": mail_msg(
                "Sikemux",
                "sikemux",
                "sikemux",
                &format!("{CALM_HEADING}\n- @Hantengu finished its turn")
            )
        }))
        .turn_started()
        .at(t3 + 11_000)
        .update(chunk("-", "w4"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 5 (25s): Trigger + browser_navigate, silent `-`
    let t4 = t0 + 180_000;
    chat.at(t4)
        .prompt(json!({ "text": trigger_msg("Recheck the inbox", "Open Gmail.") }))
        .turn_started()
        .at(t4 + 5_000)
        .update(call_start(
            "tc-4",
            "sikemux-tools__browser_navigate",
            json!({ "url": "https://mail.google.com/mail/u/0/#label/Investors" }),
        ))
        .at(t4 + 7_300)
        .update(call_done("tc-4", json!({ "ok": true })))
        .at(t4 + 25_000)
        .update(chunk("-", "w5"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 6 (35s): Trigger + thought + browser_state + memory_add + closing visible reply
    let t5 = t0 + 240_000;
    chat.at(t5)
        .prompt(json!({ "text": trigger_msg("Recheck the inbox", "Read replies.") }))
        .turn_started()
        .at(t5 + 2_000)
        .update(thought(
            "w6",
            "Kae Capital asks for an intro call and two firms passed. Worth telling Kishore now.",
        ))
        .at(t5 + 5_000)
        .update(call_start(
            "tc-5",
            "sikemux-tools__browser_state",
            json!({ "selector": "main" }),
        ))
        .at(t5 + 6_800)
        .update(call_done("tc-5", json!({ "text": "Kae Capital" })))
        .at(t5 + 10_000)
        .update(call_start(
            "tc-6",
            "sikemux-tools__memory_add",
            json!({ "kind": "knowledge", "text": "Log 2 passes" }),
        ))
        .at(t5 + 10_096)
        .update(call_done("tc-6", json!({ "note": "Kept as #200." })))
        .at(t5 + 35_000)
        .update(chunk(
            "Kae Capital invited you for an intro call (plus 2 passes logged).",
            "w6",
        ))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    // Human turn rows [0, 1] are untouched.
    assert!(rows[0].fold.is_none());
    assert!(rows[1].fold.is_none());

    let stretch_rows = &rows[2..];
    let first_asst = stretch_rows
        .iter()
        .find(|row| row.role == ChatRole::Assistant)
        .expect("first assistant row of stretch");
    let fold_id = first_asst.id.clone();

    // Every row in the 6-wake stretch shares one WorkFold id (A0.id) and has zero TeamFold.
    let mut stretch_holders = 0usize;
    for row in stretch_rows {
        let fold = row
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("row {} should belong to the stretch", row.id));
        assert_eq!(fold.id, fold_id);
        assert!(
            row.team.is_none(),
            "row {} should not have an orphan TeamFold inside the stretch",
            row.id
        );
        if row.id == fold_id {
            assert!(fold.stretch.is_some());
            stretch_holders += 1;
        } else {
            assert!(
                fold.stretch.is_none(),
                "stretch payload must only sit on the summary row"
            );
        }
    }
    assert_eq!(stretch_holders, 1);

    let summary_fold = first_asst.fold.as_ref().unwrap();
    assert_eq!(summary_fold.calls, 6);
    assert_eq!(summary_fold.took, Some(124_000));
    assert!(!summary_fold.thought);

    let stretch = summary_fold.stretch.as_ref().unwrap();
    assert_eq!(stretch.at, Some(t0));
    assert_eq!(stretch.ended_at, Some(t5 + 35_000));
    assert_eq!(stretch.took, Some(124_000));
    assert_eq!(stretch.calls, 6);
    assert_eq!(stretch.messages, 3);
    assert!(stretch.replied);
    assert_eq!(stretch.wakes.len(), 6);

    // Verify causes for each wake.
    assert_eq!(stretch.wakes[0].causes.len(), 1);
    assert_eq!(stretch.wakes[0].causes[0].kind, WakeCauseKind::Trigger);
    assert_eq!(
        stretch.wakes[0].causes[0].title,
        "Reply watcher (21:30 IST)"
    );

    assert_eq!(stretch.wakes[1].causes.len(), 1);
    assert_eq!(stretch.wakes[1].causes[0].kind, WakeCauseKind::Mail);
    assert_eq!(stretch.wakes[1].causes[0].name.as_deref(), Some("Hantengu"));

    assert_eq!(stretch.wakes[2].causes.len(), 2);
    assert_eq!(stretch.wakes[2].causes[0].kind, WakeCauseKind::Mail);
    assert_eq!(stretch.wakes[2].causes[1].kind, WakeCauseKind::Trigger);
    assert_eq!(stretch.wakes[2].causes[1].title, "Check on @Hantengu");

    assert_eq!(stretch.wakes[3].causes.len(), 1);
    assert_eq!(stretch.wakes[3].causes[0].kind, WakeCauseKind::Sikemux);
    assert!(stretch.wakes[3].entries.is_empty());
    assert_eq!(stretch.wakes[3].took, Some(11_000));

    assert_eq!(stretch.wakes[4].causes[0].kind, WakeCauseKind::Trigger);
    assert_eq!(stretch.wakes[5].causes[0].kind, WakeCauseKind::Trigger);
    assert!(stretch.wakes[5].replied);

    // Verify flat inline timeline entries (no nested folds).
    assert_eq!(stretch.wakes[0].entries.len(), 2);
    assert!(matches!(
        &stretch.wakes[0].entries[0],
        WakeEntry::Thought { text, truncated: false, .. }
            if text.contains("lightweight browser worker")
    ));
    assert!(matches!(
        &stretch.wakes[0].entries[1],
        WakeEntry::Tool { category, took: Some(354), has_detail: true, .. }
            if category == "agent"
    ));

    assert_eq!(stretch.wakes[5].entries.len(), 3);
    assert!(matches!(
        &stretch.wakes[5].entries[0],
        WakeEntry::Thought { .. }
    ));
    assert!(matches!(
        &stretch.wakes[5].entries[1],
        WakeEntry::Tool { category, took: Some(1_800), .. } if category == "browser"
    ));
    assert!(matches!(
        &stretch.wakes[5].entries[2],
        WakeEntry::Tool { category, took: Some(96), .. } if category == "memory"
    ));

    // Closing assistant row keeps its visible reply in `shown`; silent wakes hide all parts.
    let last_row = stretch_rows.last().unwrap();
    assert_eq!(last_row.role, ChatRole::Assistant);
    assert!(!last_row.fold.as_ref().unwrap().shown.is_empty());
    for row in &stretch_rows[..stretch_rows.len() - 1] {
        assert!(row.fold.as_ref().unwrap().shown.is_empty());
    }

    // Re-settling from scratch (`settle_all`) matches incremental `settle_runs` identically.
    let live_snapshot: Vec<_> = chat
        .fold
        .main
        .rows
        .iter()
        .map(|row| (row.msg.fold.clone(), row.msg.team.clone()))
        .collect();
    for row in &mut chat.fold.main.rows {
        row.msg.fold = None;
        row.msg.team = None;
    }
    turns::settle_all(&mut chat.fold.main.rows, false, false);
    for ((live_fold, live_team), replayed) in live_snapshot.iter().zip(&chat.fold.main.rows) {
        assert_eq!(live_fold, &replayed.msg.fold);
        assert_eq!(live_team, &replayed.msg.team);
    }
}

#[test]
fn quiet_stretch_single_trigger_wake_carries_cause_and_flat_entries() {
    let mut chat = Chat::new();
    let t0 = 1_795_488_600_000u64;
    chat.at(t0)
        .prompt(json!({
            "text": "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nReply watcher\n\nCheck status.\n</agent-message>"
        }))
        .turn_started()
        .at(t0 + 1_000)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "m1",
            "content": { "type": "text", "text": "Checking inbox once." }
        }))
        .at(t0 + 2_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tc-1",
            "title": "sikemux-tools__browser_state",
            "kind": "read",
            "status": "in_progress",
            "rawInput": { "selector": "body" }
        }))
        .at(t0 + 2_500)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-1",
            "status": "completed",
            "rawOutput": { "ok": true }
        }))
        .at(t0 + 20_000)
        .update(chunk("-", "m1"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 2);
    let fold_id = rows[1].id.clone();
    assert_eq!(rows[0].fold.as_ref().unwrap().id, fold_id);
    assert!(rows[0].fold.as_ref().unwrap().stretch.is_none());
    let stretch = rows[1]
        .fold
        .as_ref()
        .and_then(|fold| fold.stretch.as_ref())
        .expect("single trigger wake produces a 1-wake stretch");
    assert_eq!(stretch.wakes.len(), 1);
    assert_eq!(stretch.calls, 1);
    assert_eq!(stretch.took, Some(20_000));
    assert!(!stretch.replied);
    assert_eq!(stretch.wakes[0].causes[0].kind, WakeCauseKind::Trigger);
    assert_eq!(stretch.wakes[0].causes[0].title, "Reply watcher");
    assert_eq!(stretch.wakes[0].entries.len(), 2);
}

#[test]
fn quiet_stretch_breaks_on_a_human_message_and_keeps_a_failed_call() {
    let mut chat = Chat::new();
    let t0 = 1_795_488_600_000u64;
    let trigger =
        "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nWatch\n\nPoll.\n</agent-message>";

    // Wake 1: silent trigger + tool
    chat.at(t0)
        .prompt(json!({ "text": trigger }))
        .turn_started()
        .at(t0 + 2_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "sikemux-tools__browser_state",
            "kind": "read",
            "status": "completed"
        }))
        .at(t0 + 5_000)
        .update(chunk("-", "a1"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Human message breaks stretch 1.
    chat.at(t0 + 10_000)
        .prompt(json!({ "text": "Status?" }))
        .turn_started()
        .at(t0 + 12_000)
        .update(chunk("Still checking.", "a2"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 2: trigger + failed tool, which folds like any other call.
    chat.at(t0 + 20_000)
        .prompt(json!({ "text": trigger }))
        .turn_started()
        .at(t0 + 21_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t2",
            "title": "sikemux-tools__browser_navigate",
            "kind": "fetch",
            "status": "failed",
            "rawOutput": { "error": "timeout" }
        }))
        .at(t0 + 22_000)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "a3",
            "content": { "type": "text", "text": "Will retry on next tick." }
        }))
        .at(t0 + 25_000)
        .update(chunk("-", "a3"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 3: trigger + tool, joining the stretch of wake 2.
    chat.at(t0 + 30_000)
        .prompt(json!({ "text": trigger }))
        .turn_started()
        .at(t0 + 32_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t3",
            "title": "sikemux-tools__browser_state",
            "kind": "read",
            "status": "completed"
        }))
        .at(t0 + 35_000)
        .update(chunk("-", "a4"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    let stretches: Vec<_> = rows
        .iter()
        .filter_map(|row| row.fold.as_ref()?.stretch.as_ref())
        .collect();
    let wakes: Vec<usize> = stretches.iter().map(|it| it.wakes.len()).collect();
    assert_eq!(wakes, [1, 2], "only the human message splits the stretch");
    assert_eq!(stretches[1].calls, 2);
    assert!(matches!(
        &stretches[1].wakes[0].entries[0],
        WakeEntry::Tool {
            status: Some(ToolStatus::Failed),
            ..
        }
    ));
}

#[test]
fn quiet_stretch_keeps_trailing_live_wake_unfolded_until_completed() {
    let mut chat = Chat::new();
    let t0 = 1_795_488_600_000u64;
    let trigger =
        "<agent-message from=\"Trigger\" agent-id=\"trigger\">\nPoll\n\nCheck.\n</agent-message>";

    // Wake 1 finishes silently.
    chat.at(t0)
        .prompt(json!({ "text": trigger }))
        .turn_started()
        .at(t0 + 2_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "sikemux-tools__browser_state",
            "kind": "read",
            "status": "completed"
        }))
        .at(t0 + 10_000)
        .update(chunk("-", "a1"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    // Wake 2 starts and is currently streaming (live).
    chat.at(t0 + 20_000)
        .prompt(json!({ "text": trigger }))
        .turn_started()
        .at(t0 + 22_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t2",
            "title": "sikemux-tools__browser_state",
            "kind": "read",
            "status": "in_progress"
        }));
    chat.flush();

    let live_rows = chat.rows();
    assert_eq!(
        live_rows[1]
            .fold
            .as_ref()
            .and_then(|f| f.stretch.as_ref())
            .map(|s| s.wakes.len()),
        Some(1)
    );
    let live_len = live_rows.len();
    assert!(
        live_rows[live_len - 2].fold.is_none(),
        "live wake prompt stays unfolded"
    );
    assert!(
        live_rows[live_len - 1].fold.is_none(),
        "live wake assistant stays unfolded"
    );

    // Once Wake 2 finishes, it merges cleanly into Wake 1's stretch.
    chat.at(t0 + 25_000)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t2",
            "status": "completed"
        }))
        .at(t0 + 30_000)
        .update(chunk("-", "a2"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let settled = chat.rows();
    let fold_id = settled[1].id.clone();
    for row in &settled {
        assert_eq!(row.fold.as_ref().unwrap().id, fold_id);
    }
    let stretch = settled[1].fold.as_ref().unwrap().stretch.as_ref().unwrap();
    assert_eq!(stretch.wakes.len(), 2);
    assert_eq!(stretch.calls, 2);
    assert_eq!(stretch.took, Some(20_000));
}

/// The agent's rows that show a thought or a tool call outside any fold, by row id.
fn bare_work(rows: &[ChatMessage]) -> Vec<&str> {
    rows.iter()
        .filter(|row| row.role == ChatRole::Assistant)
        .filter(|row| {
            (0u64..).zip(&row.parts).any(|(at, part)| {
                matches!(part, ChatPart::Thought { .. } | ChatPart::Tool { .. })
                    && row
                        .fold
                        .as_ref()
                        .is_none_or(|fold| fold.shown.contains(&at))
            })
        })
        .map(|row| row.id.as_str())
        .collect()
}

fn work_then(chat: &mut Chat, at: u64, opened_by: &str, taken_over_by: &str) {
    let thought = |text: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } });
    let tool = |id: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": "cargo check", "kind": "execute", "status": "completed" });
    chat.at(at)
        .prompt(json!({ "text": opened_by }))
        .turn_started()
        .at(at + 2_000)
        .update(thought("Reading the fold code first."))
        .update(tool("call-1"))
        .at(at + 9_000)
        .update(thought("The run is cut where the next message lands."))
        .update(tool("call-2"))
        .at(at + 30_000)
        .prompt(json!({ "text": taken_over_by }))
        .at(at + 31_000)
        .update(thought("Taking the new message in."));
    chat.flush();
}

const MAIL: &str = "<agent-message from=\"@Rickert\" agent-id=\"agent-rickert\" cli=\"claude\">\nPhase 1 is in.\n</agent-message>";

/// 24 Dec, v0.6.8-nightly.151: a steer sent while the agent had only thought and called tools
/// left that work bare in the transcript for good, with no line to fold it behind.
#[test]
fn work_a_steer_cut_off_folds_while_the_turn_runs_on() {
    let mut chat = Chat::new();
    work_then(&mut chat, 1_000, "Fix the fold.", "Also drop the heading.");
    let rows = chat.rows();
    assert!(chat.head().running);
    let cut = rows[1].fold.as_ref().expect("the work before the steer");
    assert_eq!((cut.calls, cut.took), (2, Some(30_000)));
    assert!(rows[3].fold.is_none(), "the run still at work has no fold");
    assert_eq!(bare_work(&rows), [rows[3].id.as_str()]);

    chat.at(40_000)
        .update(chunk("Both are done.", "reply"))
        .turn_completed(Some("end_turn"));
    let rows = chat.rows();
    assert_eq!(bare_work(&rows), [""; 0]);
    assert_ne!(
        rows[1].fold.as_ref().map(|fold| &fold.id),
        rows[3].fold.as_ref().map(|fold| &fold.id),
        "each side of the steer folds behind its own line"
    );
}

/// The same day on @Chief: a teammate's message landed mid-turn and spilled the thoughts and
/// tool calls before it, though the live row under it stayed folded.
#[test]
fn work_a_mid_turn_message_cut_off_folds_while_the_turn_runs_on() {
    let mut chat = Chat::new();
    work_then(&mut chat, 1_000, "Fix the fold.", MAIL);
    let rows = chat.rows();
    assert!(chat.head().running);
    assert_eq!(rows[1].fold.as_ref().map(|fold| fold.calls), Some(2));
    assert_eq!(bare_work(&rows), [rows[3].id.as_str()]);
}

/// A worker woken by one message and cut off by the next is the same case.
#[test]
fn work_a_message_began_and_another_cut_off_folds_while_the_turn_runs_on() {
    let mut chat = Chat::new();
    work_then(&mut chat, 1_000, MAIL, MAIL);
    let rows = chat.rows();
    assert!(chat.head().running);
    let last = rows.last().expect("the run still at work");
    assert_eq!(bare_work(&rows), [last.id.as_str()]);
}

#[test]
fn sikemux_non_file_tools_never_classify_as_files() {
    let mut chat = Chat::new();
    let cases = [
        (
            "c1",
            "mcp__sikemux-tools__memory_add",
            "edit",
            json!({ "text": "Always check worktree refs" }),
            ToolFamily::Other,
            ToolIntent::Edit,
        ),
        (
            "c2",
            "mcp__sikemux-tools__memory_update",
            "edit",
            json!({ "id": 12, "text": "Updated note" }),
            ToolFamily::Other,
            ToolIntent::Edit,
        ),
        (
            "c3",
            "mcp__sikemux-tools__memory_list",
            "read",
            json!({ "query": "worktree" }),
            ToolFamily::Other,
            ToolIntent::Read,
        ),
        (
            "c4",
            "mcp__sikemux-tools__decide",
            "edit",
            json!({ "text": "Fix all three dogfood bugs" }),
            ToolFamily::Other,
            ToolIntent::Edit,
        ),
        (
            "c5",
            "mcp__sikemux-tools__task_update",
            "edit",
            json!({ "task": 42, "status": "done" }),
            ToolFamily::Trackers,
            ToolIntent::Edit,
        ),
        (
            "c6",
            "mcp__sikemux-tools__task",
            "edit",
            json!({ "action": "add", "title": "Follow up" }),
            ToolFamily::Trackers,
            ToolIntent::Edit,
        ),
        (
            "c7",
            "mcp__sikemux-tools__task",
            "read",
            json!({ "action": "list" }),
            ToolFamily::Trackers,
            ToolIntent::Read,
        ),
        (
            "c8",
            "mcp_sikemux-tools_call",
            "edit",
            json!({ "name": "memory_add", "arguments": { "text": "Remember via gateway" } }),
            ToolFamily::Other,
            ToolIntent::Edit,
        ),
        (
            "c9",
            "mcp__sikemux-tools__trigger",
            "edit",
            json!({ "action": "add", "title": "CI watch" }),
            ToolFamily::Other,
            ToolIntent::Edit,
        ),
        (
            "c10",
            "mcp__sikemux-tools__vault_list",
            "read",
            json!({}),
            ToolFamily::Other,
            ToolIntent::Read,
        ),
        (
            "c11",
            "memory_add",
            "edit",
            json!({ "text": "Bare memory_add call" }),
            ToolFamily::Other,
            ToolIntent::Edit,
        ),
        (
            "c12",
            "Read",
            "read",
            json!({ "file_path": "/repo/src/lib.rs" }),
            ToolFamily::Files,
            ToolIntent::Read,
        ),
        (
            "c13",
            "Edit",
            "edit",
            json!({ "file_path": "/repo/src/lib.rs" }),
            ToolFamily::Files,
            ToolIntent::Edit,
        ),
    ];

    for (id, title, kind, input, _, _) in &cases {
        chat.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": title,
            "kind": kind,
            "status": "completed",
            "rawInput": input,
        }));
    }

    let rows = chat.rows();
    let calls: Vec<&ToolCall> = rows
        .iter()
        .flat_map(|row| row.parts.iter())
        .filter_map(|part| match part {
            ChatPart::Tool { tool, .. } => Some(tool),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), cases.len());

    for (call, (_, title, _, _, expected_family, expected_intent)) in calls.iter().zip(&cases) {
        assert_eq!(
            call.row.family, *expected_family,
            "{title} got unexpected family {:?}",
            call.row.family
        );
        assert_eq!(
            call.row.intent, *expected_intent,
            "{title} got unexpected intent {:?}",
            call.row.intent
        );
    }
}

#[test]
fn live_mid_turn_text_folds_pre_text_work_above_and_keeps_post_text_live_work_below() {
    // Subcase A: single-message stream (no messageId) like @Asta's turn:
    // [Thought, Tool(done), Text, Tool(running), Thought]
    let mut chat = Chat::new();
    let mid_text = "It merges cleanly, but main changed some of the same files. I'll build the combination here before merging.";
    chat.at(10_000)
        .prompt(json!({ "text": "merge main", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(say("agent_thought_chunk", "Checking how main merges."))
        .at(12_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "fetch",
            "title": "git fetch -q origin main",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "git fetch -q origin main" }
        }))
        .at(15_000)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "fetch",
            "status": "completed"
        }))
        .at(16_000)
        .update(say("agent_message_chunk", mid_text))
        .at(18_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "rev-parse",
            "title": "git rev-parse HEAD^{tree}",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "git rev-parse HEAD^{tree}" }
        }));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 3, "post-text tool must split into its own row");
    let pre = &rows[1];
    let post = &rows[2];
    let pre_fold = pre
        .fold
        .as_ref()
        .expect("pre-text work must fold above emitted mid-turn text");
    assert_eq!(pre_fold.id, pre.id);
    assert_eq!(pre_fold.last, pre.id);
    assert_eq!(pre_fold.calls, 1);
    assert!(!pre_fold.thought);
    assert_eq!(pre_fold.from, 2);
    assert_eq!(pre_fold.shown, vec![2]);
    assert_eq!(pre_fold.took, Some(8_000));
    assert!(
        post.fold.is_none(),
        "post-text live tool row stays unfolded"
    );
    assert_eq!(post.sent_at, Some(18_000));

    let live = chat
        .head()
        .live_work
        .as_ref()
        .expect("trailing post-text tool exposes live_work");
    assert_eq!(live.from, post.id);
    assert_eq!(live.last, post.id);
    assert_eq!(live.began, Some(18_000));
    assert_eq!(live.calls, 1);
    assert_eq!(live.peek, None);

    // A post-text thought stays in the post-text live row and updates live_work.peek.
    chat.at(19_000).update(say(
        "agent_thought_chunk",
        "Waiting for the tree hash before building.",
    ));
    chat.flush();
    let rows = chat.rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        chat.head()
            .live_work
            .as_ref()
            .and_then(|live| live.peek.as_deref()),
        Some("Waiting for the tree hash before building.")
    );

    // Subcase B: messageId-bearing stream where post-text thought reuses the same messageId.
    let mut multi = Chat::new();
    multi
        .at(10_000)
        .prompt(json!({ "text": "merge main", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "m1",
            "content": { "type": "text", "text": "Inspecting main." }
        }))
        .at(12_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "fetch-b",
            "title": "git fetch -q origin main",
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "git fetch -q origin main" }
        }))
        .at(15_000)
        .update(chunk(mid_text, "m2"))
        .at(17_000)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "m2",
            "content": { "type": "text", "text": "Checking tree hash next." }
        }))
        .at(18_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "rev-parse-b",
            "title": "git rev-parse HEAD^{tree}",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "git rev-parse HEAD^{tree}" }
        }));
    multi.flush();

    let rows = multi.rows();
    assert_eq!(rows.len(), 4);
    let fold_a = rows[1].fold.as_ref().expect("pre-text work row folded");
    let fold_b = rows[2]
        .fold
        .as_ref()
        .expect("mid-turn text row carries pre-text fold");
    assert_eq!(fold_a.id, rows[1].id);
    assert_eq!(fold_b.id, rows[1].id);
    assert_eq!(fold_b.last, rows[2].id);
    assert_eq!(fold_b.from, 0);
    assert_eq!(fold_b.shown, vec![0]);
    assert!(rows[3].fold.is_none());
    let live = multi
        .head()
        .live_work
        .as_ref()
        .expect("post-text thought + tool expose live_work");
    assert_eq!(live.from, rows[3].id);
    assert_eq!(live.last, rows[3].id);
    assert_eq!(live.calls, 1);
    assert_eq!(live.peek.as_deref(), Some("Checking tree hash next."));
}

#[test]
fn live_emitted_text_without_post_text_work_folds_pre_text_work_above_and_leaves_thinking_below() {
    // Subcase A: wake-prompted running turn like anumana @Chief:
    // [Wake prompt -> Thought + completed tools -> full response text] while running: true.
    let mut chat = Chat::new();
    let wake = "<agent-message from=\"@Chief\" agent-id=\"chief\">\nOn it — spawned a Neon worker.\n</agent-message>";
    let alert = "Frontier Radar Alert: inclusionAI/Ling-3.3-flash (Ant Group / inclusionAI) just landed with major throughput gains.";
    chat.at(10_000)
        .prompt(json!({ "text": wake }))
        .turn_started()
        .at(11_000)
        .update(say(
            "agent_thought_chunk",
            "Evaluating the Ling-3.3-flash release details.",
        ))
        .at(12_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "read-1",
            "title": "Read",
            "kind": "read",
            "status": "in_progress",
            "rawInput": { "file_path": "/repo/README.md" }
        }))
        .at(20_000)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "read-1",
            "status": "completed"
        }))
        .at(25_000)
        .update(chunk(alert, "reply-1"));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 3);
    assert!(rows[0].fold.is_none(), "live wake prompt stays unfolded");
    let pre_fold = rows[1]
        .fold
        .as_ref()
        .expect("pre-text work folds above alert");
    let reply_fold = rows[2]
        .fold
        .as_ref()
        .expect("alert row carries pre-text fold");
    assert_eq!(pre_fold.id, rows[1].id);
    assert_eq!(reply_fold.id, rows[1].id);
    assert_eq!(reply_fold.last, rows[2].id);
    assert_eq!(reply_fold.calls, 1);
    assert_eq!(reply_fold.from, 0);
    assert_eq!(reply_fold.shown, vec![0]);
    assert!(chat.head().running);
    assert_eq!(
        chat.head().live_work,
        None,
        "no post-text live work yet so nothing renders above the alert"
    );
    assert_eq!(chat.head().activity, Some(ChatActivity::Thinking));

    // Subcase B: turn with NO pre-text work ([Text] then [Tool(running)]):
    // live_work still anchors at the post-text tool row, never above Text.
    let mut bare = Chat::new();
    bare.at(10_000)
        .prompt(json!({ "text": "go", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(say("agent_message_chunk", "Starting now."))
        .flush();
    assert_eq!(bare.rows()[1].fold, None);
    assert_eq!(bare.head().live_work, None);
    assert_eq!(bare.head().activity, Some(ChatActivity::Thinking));

    bare.at(12_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "run-1",
            "title": "cargo check",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "cargo check" }
        }))
        .flush();
    let rows = bare.rows();
    assert_eq!(rows.len(), 3);
    assert!(rows[1].fold.is_none());
    let live = bare
        .head()
        .live_work
        .as_ref()
        .expect("post-text tool is live");
    assert_eq!(live.from, rows[2].id);
    assert_eq!(live.last, rows[2].id);
    assert_eq!(live.began, Some(12_000));
    assert_eq!(live.calls, 1);
}

#[test]
fn settled_multi_stretch_turn_keeps_post_text_work_folded_below_earlier_text() {
    // Subcase A: [work1, big Text, work2, short Text] -> work2 folds below big Text.
    let big = "Frontier Radar Alert: full multi-paragraph analysis of the release and benchmark deltas across every category in detail.";
    let short = "Checks green.";
    let mut chat = Chat::new();
    chat.at(10_000)
        .prompt(json!({ "text": "check release", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(say("agent_thought_chunk", "Reading release notes."))
        .at(12_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Read",
            "kind": "read",
            "status": "in_progress",
            "rawInput": { "file_path": "/repo/a.md" }
        }))
        .at(15_000)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t1",
            "status": "completed"
        }))
        .at(20_000)
        .update(chunk(big, "m-big"))
        .at(30_000)
        .update(say("agent_thought_chunk", "Running follow-up check."))
        .at(31_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t2",
            "title": "cargo test",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "cargo test" }
        }))
        .at(38_000)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t2",
            "status": "completed"
        }))
        .at(40_000)
        .update(chunk(short, "m-short"))
        .turn_completed(Some("end_turn"));
    chat.flush();

    let rows = chat.rows();
    // rows: [0: User, 1: work1, 2: big, 3: work2, 4: short]
    assert_eq!(rows.len(), 5);
    let f1_work = rows[1].fold.as_ref().expect("work1 folded");
    let f1_text = rows[2].fold.as_ref().expect("big text carries work1 fold");
    let f2_work = rows[3].fold.as_ref().expect("work2 folded");
    let f2_text = rows[4]
        .fold
        .as_ref()
        .expect("short text carries work2 fold");
    assert_eq!(f1_work.id, rows[1].id);
    assert_eq!(f1_text.id, rows[1].id);
    assert_eq!(f1_text.last, rows[2].id);
    assert_eq!(f1_text.calls, 1);
    assert_eq!(f1_text.shown, vec![0]);

    assert_ne!(
        f2_work.id, f1_work.id,
        "work2 must never be hoisted into work1's fold"
    );
    assert_eq!(f2_work.id, rows[3].id);
    assert_eq!(f2_text.id, rows[3].id);
    assert_eq!(f2_text.last, rows[4].id);
    assert_eq!(f2_text.calls, 1);
    assert_eq!(f2_text.shown, vec![0]);

    assert!(rows[2].meta.is_none());
    assert!(rows[4].meta.is_some());
    assert_eq!(chat.head().live_work, None);

    // Subcase B: [work1, short Text, work2, big Text] -> short narration still folds behind big Text.
    let mut narration = Chat::new();
    narration
        .at(10_000)
        .prompt(json!({ "text": "fix it", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "n1",
            "title": "Read",
            "kind": "read",
            "status": "completed",
            "rawInput": { "file_path": "/repo/a.rs" }
        }))
        .at(12_000)
        .update(chunk("Checking next.", "n-short"))
        .at(15_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "n2",
            "title": "cargo test",
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "cargo test" }
        }))
        .at(20_000)
        .update(chunk(big, "n-big"))
        .turn_completed(Some("end_turn"));
    narration.flush();

    let rows = narration.rows();
    let fold_id = rows[1]
        .fold
        .as_ref()
        .expect("single settled fold")
        .id
        .clone();
    for row in &rows[1..] {
        let fold = row.fold.as_ref().expect("every row shares the fold");
        assert_eq!(fold.id, fold_id);
        assert_eq!(fold.calls, 2);
    }
    assert!(rows[2].fold.as_ref().unwrap().shown.is_empty());
    assert_eq!(rows[4].fold.as_ref().unwrap().shown, vec![0]);

    // Subcase C: [work1, big Text, work2(stopped)] -> work2 folds below big Text with stopped=true.
    let mut stopped = Chat::new();
    stopped
        .at(10_000)
        .prompt(json!({ "text": "run check", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "s1",
            "title": "Read",
            "kind": "read",
            "status": "completed",
            "rawInput": { "file_path": "/repo/a.rs" }
        }))
        .at(15_000)
        .update(chunk(big, "s-big"))
        .at(20_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "s2",
            "title": "cargo test",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "cargo test" }
        }))
        .at(25_000)
        .turn_completed(Some("cancelled"));
    stopped.flush();

    let rows = stopped.rows();
    assert_eq!(rows.len(), 4);
    let f1 = rows[2]
        .fold
        .as_ref()
        .expect("pre-text work folded above big text");
    let f2 = rows[3]
        .fold
        .as_ref()
        .expect("stopped post-text work folded below big text");
    assert_eq!(f1.id, rows[1].id);
    assert!(!f1.stopped);
    assert_eq!(f1.shown, vec![0]);
    assert_eq!(f2.id, rows[3].id);
    assert!(f2.stopped);
    assert_eq!(f2.calls, 1);
    assert!(f2.shown.is_empty());
}

fn inline_code_spans(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                inline_code_spans(item, out);
            }
        }
        Value::Object(map) => {
            if map.get("t").and_then(Value::as_str) == Some("code") {
                if let Some(code) = map.get("v").and_then(Value::as_str) {
                    out.push(code.to_owned());
                }
            }
            for child in map.values() {
                inline_code_spans(child, out);
            }
        }
        _ => {}
    }
}

/// Task #3992: a trigger firing mid-stream right after an opening backtick must not split
/// the streaming assistant markdown row or invert inline code spans for the rest of the reply.
#[test]
fn mid_stream_trigger_keeps_streaming_assistant_markdown_intact() {
    let chunk1 = "3. Once you tap `";
    let chunk2 = "Research`/`Build`, **your `gotrade` `@Chief` (or Space `@Chief`) wakes up** and can immedi";
    let chunk3 = "ately forward it straight to your **`sikemux` `@Chief`** via cross-project consult (`agent_send(to: \"chief:sikemux\", ...)`), which already works across all your own projects on your host.";
    let full = format!("{chunk1}{chunk2}{chunk3}");
    let trigger = "<agent-message from=\"Trigger\" agent-id=\"trigger\" cli=\"sikemux\" note=\"Sent by trigger 10312 (Watch nightly dispatch 52110097041 (06a7b425)).\">\nWatch nightly dispatch 52110097041 (06a7b425)\n</agent-message>";
    let expected_codes = [
        "Research",
        "Build",
        "gotrade",
        "@Chief",
        "@Chief",
        "sikemux",
        "@Chief",
        "agent_send(to: \"chief:sikemux\", ...)",
    ];

    // Live incremental streaming path (with flushes between chunks and trigger).
    let mut live = Chat::new();
    live.at(10_000)
        .prompt(json!({ "text": "How does cross-project consult work?", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(chunk(chunk1, "step-45017"));
    live.flush();
    assert!(
        live.fold.main.rows[1].sides[0].doc.is_some(),
        "streaming assistant row should open a warm markdown doc"
    );

    live.at(11_016)
        .prompt(json!({ "text": trigger, "paths": [] }));
    live.flush();
    assert!(
        live.fold.main.rows[1].sides[0].doc.is_some(),
        "mid-stream trigger must not drop the warm markdown doc of the still-streaming row"
    );

    live.at(11_211).update(chunk(chunk2, "step-45017"));
    let mid_changes = live.flush();
    assert!(
        live.fold.main.rows[1].sides[0].doc.is_some(),
        "markdown doc stays warm while continuing past the mid-stream trigger"
    );
    let reply_id = live.fold.main.rows[1].msg.id.clone();
    assert!(
        mid_changes
            .iter()
            .any(|change| matches!(change, ChatChange::Text { row, .. } if row == &reply_id)),
        "continuing chunk must patch the original assistant row incrementally: {mid_changes:?}"
    );

    live.at(12_331).update(chunk(chunk3, "step-45017"));
    live.flush();

    live.at(13_044)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "step-45019",
            "content": { "type": "text", "text": "Nightly dispatch 52110097041 fired; checking run status." }
        }))
        .at(13_200)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "gh-run",
            "title": "gh run list",
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "gh run list --limit 1" }
        }));
    live.flush();
    assert!(
        live.fold.main.rows[1].sides[0].doc.is_none(),
        "once the post-trigger assistant step opens, the earlier row's warm doc must finalize and drop"
    );

    live.at(14_000).turn_completed(Some("end_turn"));
    live.flush();

    let assert_transcript = |rows: &[ChatMessage], label: &str| {
        assert_eq!(
            rows.len(),
            4,
            "{label}: expected [user, unbroken reply, trigger, post-trigger work], got {rows:?}"
        );
        assert_eq!(rows[0].role, ChatRole::User);
        assert_eq!(rows[1].role, ChatRole::Assistant);
        assert_eq!(rows[2].role, ChatRole::User);
        assert_eq!(
            rows[2].letters.first().map(|letter| letter.kind),
            Some(LetterKind::Trigger),
            "{label}: trigger row must sit cleanly after the unbroken assistant reply"
        );
        assert_eq!(rows[3].role, ChatRole::Assistant);

        let reply_texts: Vec<(&str, Option<&Value>)> = rows[1]
            .parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Text { text, md, .. } => {
                    Some((text.as_str(), md.as_ref().map(|m| &m.blocks)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            reply_texts.len(),
            1,
            "{label}: assistant reply must stay a single unbroken text part: {reply_texts:?}"
        );
        assert_eq!(
            reply_texts[0].0, full,
            "{label}: full markdown must remain intact"
        );
        let blocks = reply_texts[0]
            .1
            .expect("reply text must have parsed markdown AST");
        let mut codes = Vec::new();
        inline_code_spans(blocks, &mut codes);
        assert_eq!(
            codes, expected_codes,
            "{label}: inline code spans must not be inverted across the mid-stream trigger"
        );
    };

    assert_transcript(&live.rows(), "live");

    // Reloaded/persisted history replay (single batch, no intermediate flushes).
    let mut replayed = Chat::new();
    replayed
        .at(10_000)
        .prompt(json!({ "text": "How does cross-project consult work?", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(chunk(chunk1, "step-45017"))
        .at(11_016)
        .prompt(json!({ "text": trigger, "paths": [] }))
        .at(11_211)
        .update(chunk(chunk2, "step-45017"))
        .at(12_331)
        .update(chunk(chunk3, "step-45017"))
        .at(13_044)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "step-45019",
            "content": { "type": "text", "text": "Nightly dispatch 52110097041 fired; checking run status." }
        }))
        .at(13_200)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "gh-run",
            "title": "gh run list",
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "gh run list --limit 1" }
        }))
        .at(14_000)
        .turn_completed(Some("end_turn"));
    replayed.flush();

    assert_transcript(&replayed.rows(), "replayed");
}

/// Out-of-band triggers, calm agent letters, and notices arriving mid-stream must also keep
/// messageId-less text streams and mid-stream bullets intact while still splitting real post-text tools.
#[test]
fn mid_stream_out_of_band_events_without_message_id_keep_markdown_and_bullets_intact() {
    let trigger = "<agent-message from=\"Trigger\" agent-id=\"trigger\" cli=\"sikemux\" note=\"Sent by trigger 10312 (Watch nightly).\">\nWatch nightly\n</agent-message>";
    let calm_letter = update::letter(&AgentLetter {
        kind: LetterKind::Message,
        name: "@Iguro".into(),
        agent_id: "agent-iguro".into(),
        cli: "claude".into(),
        text: "PR #683 is green.".into(),
        tree: None,
        question: String::new(),
        question_tree: None,
        trigger: None,
        attachments: Vec::new(),
    });

    // Subcase A: messageId-less streaming across a mid-stream trigger + calm letter, ending on turn_completed.
    let mut no_id = Chat::new();
    no_id
        .at(10_000)
        .prompt(json!({ "text": "Explain consult", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(say("agent_message_chunk", "3. Once you tap `"))
        .at(11_050)
        .prompt(json!({ "text": trigger, "paths": [] }))
        .at(11_060)
        .update(calm_letter.clone())
        .at(11_100)
        .update(say(
            "agent_message_chunk",
            "Research`/`Build`, **your `gotrade` `@Chief`** wakes up.",
        ))
        .at(12_000)
        .turn_completed(Some("end_turn"));
    no_id.flush();

    let rows = no_id.rows();
    assert_eq!(
        rows.len(),
        4,
        "expected [user, unbroken reply, trigger, calm letter]: {rows:?}"
    );
    assert_eq!(rows[1].role, ChatRole::Assistant);
    assert_eq!(rows[1].ended_at, Some(12_000));
    assert!(
        no_id.fold.main.rows[1].sides[0].doc.is_none(),
        "turn_completed must drop warm doc on the open assistant row even behind trailing out-of-band rows"
    );
    let ChatPart::Text { text, md, .. } = &rows[1].parts[0] else {
        panic!("expected text part on row 1");
    };
    assert_eq!(
        text,
        "3. Once you tap `Research`/`Build`, **your `gotrade` `@Chief`** wakes up."
    );
    let mut codes = Vec::new();
    inline_code_spans(&md.as_ref().expect("md").blocks, &mut codes);
    assert_eq!(codes, ["Research", "Build", "gotrade", "@Chief"]);

    // Subcase B: mid-stream bullet '-' right before a trigger keeps the bullet when ' Item 1' follows.
    let mut bullet = Chat::new();
    bullet
        .at(10_000)
        .prompt(json!({ "text": "List items", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(say("agent_message_chunk", "-"))
        .at(11_050)
        .prompt(json!({ "text": trigger, "paths": [] }))
        .at(11_100)
        .update(say("agent_message_chunk", " First item"))
        .at(12_000)
        .turn_completed(Some("end_turn"));
    bullet.flush();

    let rows = bullet.rows();
    assert_eq!(
        rows.len(),
        3,
        "bullet must not be dropped or split by mid-stream trigger: {rows:?}"
    );
    let ChatPart::Text { text, .. } = &rows[1].parts[0] else {
        panic!("expected text part on row 1");
    };
    assert_eq!(text, "- First item");

    // Subcase C: mid-stream trigger + TaskNotice do not split text, while a real post-text tool still splits below (PR #666).
    let mut with_tool = Chat::new();
    with_tool
        .at(10_000)
        .prompt(json!({ "text": "Ship it", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(chunk("Checking `main` ", "m1"))
        .at(11_050)
        .prompt(json!({ "text": trigger, "paths": [] }))
        .at(11_060)
        .update(json!({
            "sessionUpdate": "task_notice",
            "taskId": "bg-1",
            "name": "cargo check",
            "state": "completed",
            "summary": "ok"
        }))
        .at(11_100)
        .update(chunk("now.", "m1"))
        .at(12_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "run-1",
            "title": "git status",
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "git status" }
        }))
        .at(13_000)
        .update(chunk("All clean.", "m1"))
        .at(14_000)
        .turn_completed(Some("end_turn"));
    with_tool.flush();

    let rows = with_tool.rows();
    let assistant_texts: Vec<&str> = rows
        .iter()
        .filter(|row| row.role == ChatRole::Assistant)
        .flat_map(|row| &row.parts)
        .filter_map(|part| match part {
            ChatPart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        assistant_texts,
        ["Checking `main` now.", "All clean."],
        "mid-stream trigger/notice must keep 'Checking `main` now.' intact while post-tool 'All clean.' stays below the tool"
    );
}

/// Task #4125: exact event sequence from @Sverkel's live Antigravity turn
/// (`agent-fb7c2fa0248344a9978ad8b0ae22a81f`, events 622..646):
/// when a pre-text segment contains a backgrounded tool still `in_progress`
/// (e.g. `run_command` cargo test) and the agent emits progress prose — and even
/// later completed tool+prose segments — before that tool finishes, the pre-text
/// work must fold behind a `WorkFold` above its prose instead of leaking raw.
#[test]
fn live_pre_text_work_with_running_tool_folds_instead_of_leaking() {
    let mut chat = Chat::new();
    chat.at(1_798_414_250_000)
        .prompt(json!({ "text": "Implement Task #4111", "paths": [] }))
        .turn_started()
        // Segment 1 (events 622..633): thought + rg + edit + cargo test (completes at 633)
        .at(1_798_414_252_440)
        .update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "messageId": "step-278",
            "content": { "type": "text", "text": "Fixing closure lifetime in sync.rs." }
        }))
        .at(1_798_414_253_022)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_rg",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "rg -n \"board::\" crates/sikemux-core/src/server/org_catalog/sync.rs"
        }))
        .at(1_798_414_253_039)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_rg",
            "status": "completed"
        }))
        .at(1_798_414_268_725)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_edit1",
            "name": "edit_file",
            "kind": "edit",
            "status": "in_progress",
            "title": "File crates/sikemux-core/src/server/org_catalog/sync.rs",
            "rawInput": { "file_path": "/repo/crates/sikemux-core/src/server/org_catalog/sync.rs" }
        }))
        .at(1_798_414_268_743)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_edit1",
            "status": "completed"
        }))
        .at(1_798_414_273_215)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_test1",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo test -p sikemux-core org_catalog::sync::tests",
            "rawInput": { "command": "cargo test -p sikemux-core org_catalog::sync::tests" }
        }))
        .at(1_798_414_286_637)
        .update(chunk(
            "\n\nWaiting for `org_catalog::sync::tests`, `org_spaces`, `project_mgmt::tests`, `sikemux-mobile`, and phone compatibility checks to complete.",
            "step-284",
        ));
    chat.flush();

    // Even right at event 631 (while call_test1 is still in_progress), Segment 1 must already
    // fold above "Waiting for..." rather than leaking unfolded with live_work == None.
    {
        let rows = chat.rows();
        assert_eq!(rows.len(), 3);
        let seg1_work = rows[1].fold.as_ref().expect(
            "Segment 1 work must fold above 'Waiting for...' even while call_test1 is in_progress",
        );
        let seg1_text = rows[2]
            .fold
            .as_ref()
            .expect("Segment 1 text row must carry Segment 1's fold");
        assert_eq!(seg1_work.id, rows[1].id);
        assert_eq!(seg1_text.id, rows[1].id);
        assert_eq!(seg1_text.last, rows[2].id);
        assert!(
            seg1_work.shown.is_empty(),
            "all pre-text tools must be tucked"
        );
        assert_eq!(seg1_text.shown, vec![0]);
        assert_eq!(seg1_work.calls, 3);
        assert_eq!(chat.head().live_work, None);
    }

    // Event 633: call_test1 completes.
    // Events 635..639: edit sync.rs (completed) + backgrounded cargo test (STILL in_progress)
    // followed by "Running..." prose.
    // Events 642..644: manage_task (completed) followed by "Tests are actively running..." prose.
    chat.at(1_798_414_471_646)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_test1",
            "status": "completed"
        }))
        .at(1_798_414_479_546)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_edit2",
            "name": "edit_file",
            "kind": "edit",
            "status": "in_progress",
            "title": "File crates/sikemux-core/src/server/org_catalog/sync.rs",
            "rawInput": { "file_path": "/repo/crates/sikemux-core/src/server/org_catalog/sync.rs" }
        }))
        .at(1_798_414_479_564)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_edit2",
            "status": "completed"
        }))
        .at(1_798_414_483_521)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_test2",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo test -p sikemux-core org_catalog::sync::tests",
            "rawInput": { "command": "cargo test -p sikemux-core org_catalog::sync::tests" }
        }))
        .at(1_798_414_499_281)
        .update(chunk(
            "\n\nRunning `org_catalog::sync::tests`, `org_spaces`, `project_mgmt::tests`, `sikemux-mobile`, and phone compatibility checks.",
            "step-290",
        ))
        .at(1_798_414_798_095)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_manage_task",
            "name": "manage_task",
            "kind": "other",
            "status": "in_progress",
            "title": "Run manage_task"
        }))
        .at(1_798_414_798_097)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_manage_task",
            "status": "completed"
        }))
        .at(1_798_414_803_682)
        .update(chunk(
            "\n\nTests are actively running and passing; waiting for the remaining checks in the chain to finish.",
            "step-294",
        ));
    chat.flush();

    // Exact live screenshot state (between events 644 and 646):
    // rows: [0: User, 1: seg1 work, 2: "Waiting...", 3: seg2 work (edit + running test),
    //        4: "Running...", 5: seg3 work (manage_task), 6: "Tests are actively running..."]
    let rows = chat.rows();
    assert_eq!(rows.len(), 7);
    assert!(chat.head().running);
    assert_eq!(chat.head().live_work, None);

    let seg1 = rows[1].fold.as_ref().expect("seg1 folded");
    assert_eq!(seg1.id, rows[1].id);
    assert_eq!(seg1.last, rows[2].id);
    assert_eq!(seg1.calls, 3);
    assert!(seg1.shown.is_empty());
    assert_eq!(rows[2].fold.as_ref().unwrap().shown, vec![0]);

    let seg2_work = rows[3]
        .fold
        .as_ref()
        .expect("Segment 2 (edit sync.rs + in-progress cargo test) must fold behind Worked instead of leaking raw");
    let seg2_text = rows[4]
        .fold
        .as_ref()
        .expect("Segment 2 prose row must carry Segment 2's fold");
    assert_eq!(seg2_work.id, rows[3].id);
    assert_eq!(seg2_text.id, rows[3].id);
    assert_eq!(seg2_text.last, rows[4].id);
    assert_eq!(seg2_work.calls, 2);
    assert!(
        seg2_work.shown.is_empty(),
        "both completed edit and still-running cargo test must be hidden while fold is shut"
    );
    assert_eq!(seg2_text.shown, vec![0]);

    let seg3_work = rows[5].fold.as_ref().expect("seg3 folded");
    let seg3_text = rows[6].fold.as_ref().expect("seg3 text carries fold");
    assert_eq!(seg3_work.id, rows[5].id);
    assert_eq!(seg3_text.id, rows[5].id);
    assert_eq!(seg3_text.last, rows[6].id);
    assert_eq!(seg3_work.calls, 1);
    assert!(seg3_work.shown.is_empty());
    assert_eq!(seg3_text.shown, vec![0]);

    // Event 646: call_test2 finally completes, followed by a new trailing running tool (event 649).
    // Segment 2 stays cleanly folded and the new post-text tool exposes live_work below Segment 3.
    chat.at(1_798_414_982_021)
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_test2",
            "status": "completed"
        }))
        .at(1_798_414_988_175)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_fmt",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo fmt --check",
            "rawInput": { "command": "cargo fmt --check" }
        }));
    chat.flush();

    let rows = chat.rows();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[3].fold.as_ref().unwrap().id, rows[3].id);
    assert!(rows[3].fold.as_ref().unwrap().shown.is_empty());
    assert!(rows[7].fold.is_none(), "trailing post-text tool stays live");
    let live = chat
        .head()
        .live_work
        .as_ref()
        .expect("trailing post-text tool exposes live_work");
    assert_eq!(live.from, rows[7].id);
    assert_eq!(live.last, rows[7].id);
    assert_eq!(live.calls, 1);

    // Same-row (no messageId) variant: [Tool(in_progress), Text] on a single row also folds
    // cleanly above its visible text without leaking or hoisting live_work above the text.
    let mut single_row = Chat::new();
    single_row
        .at(10_000)
        .prompt(json!({ "text": "run checks", "paths": [] }))
        .turn_started()
        .at(11_000)
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "bg-single",
            "title": "cargo test",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "cargo test" }
        }))
        .at(12_000)
        .update(say("agent_message_chunk", "Running checks in background."));
    single_row.flush();

    let rows = single_row.rows();
    assert_eq!(rows.len(), 2);
    let fold = rows[1]
        .fold
        .as_ref()
        .expect("same-row running tool before text must fold above text");
    assert_eq!(fold.id, rows[1].id);
    assert_eq!(fold.calls, 1);
    assert_eq!(fold.from, 1);
    assert_eq!(fold.shown, vec![1]);
    assert_eq!(single_row.head().live_work, None);
}

fn apply_catch_up(view: &mut ChatView, changes: &[ChatChange]) {
    for change in changes {
        match change {
            ChatChange::Head { set, .. } => {
                view.head = serde_json::from_value(set.clone()).expect("valid head snapshot");
            }
            ChatChange::Keep { rows } => {
                view.rows.retain(|row| rows.contains(&row.id));
            }
            ChatChange::Row { row, within: None } => {
                if let Some(existing) = view.rows.iter_mut().find(|held| held.id == row.id) {
                    *existing = row.clone();
                } else {
                    view.rows.push(row.clone());
                }
            }
            _ => {}
        }
    }
}

fn assert_no_leaked_unfolded_work(view: &ChatView) {
    let live_from = view
        .head
        .live_work
        .as_ref()
        .and_then(|live| view.rows.iter().position(|row| row.id == live.from));
    for (idx, row) in view.rows.iter().enumerate() {
        if row.role != ChatRole::Assistant {
            continue;
        }
        let has_work = row.parts.iter().any(|part| {
            matches!(
                part,
                ChatPart::Thought { .. }
                    | ChatPart::Tool {
                        page: None,
                        deliverables: None,
                        app: None,
                        gif: None,
                        ..
                    }
            )
        });
        if !has_work {
            continue;
        }
        let covered_by_live = live_from.is_some_and(|from| idx >= from);
        assert!(
            row.fold.is_some() || covered_by_live,
            "assistant row {idx} ({}) leaked unfolded thinking/tool work without WorkFold or live_work (live_work={:?})",
            row.id,
            view.head.live_work,
        );
        if let Some(fold) = &row.fold {
            let wire = serde_json::to_value(fold).expect("serialize WorkFold");
            assert!(
                wire.get("staysOpen").is_none(),
                "assistant row {idx} ({}) emitted unexpected staysOpen field: {wire}",
                row.id,
            );
        }
    }
}

#[test]
fn catch_up_after_mid_turn_trigger_and_message_delivers_work_fold_for_cut_off_run() {
    // Reproduces Task #4212 (screenshot pasted-20261228-172151087.png):
    // User prompt -> Antigravity thought + list + search (client holds mark.seq = 5 while row 1 is
    // live with fold: None) -> mid-turn Trigger ("PR #3693 CI") + mid-turn AgentMessage (@Bellemere)
    // + new live Thinking row -> client resumes via catch_up(5) / added_since(5) / rebuilt()+catch_up(5).
    // Row 1 must receive its newly computed WorkFold instead of keeping stale fold: None.
    let mut recorded: Vec<(u64, u64, ChatEventKind, Value, u64)> = Vec::new();
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    let mut next_index = 0u64;
    let mut push = |fold: &mut Fold, seq: u64, kind: ChatEventKind, payload: Value, at: u64| {
        fold.number(seq);
        fold.apply(next_index, kind, &payload, at);
        recorded.push((next_index, seq, kind, payload, at));
        next_index += 1;
    };

    push(
        &mut fold,
        1,
        ChatEventKind::Ready,
        json!({ "sessionId": ROOT, "capabilities": {}, "setup": {} }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::Prompt,
        json!({
            "text": "Can you check approved email is new engine or reusing the docs engine bruv.",
            "paths": [],
            "at": 1_000
        }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::TurnStarted,
        json!({ "at": 1_000 }),
        1_000,
    );
    fold.flush();

    push(
        &mut fold,
        2,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": {
                    "type": "text",
                    "text": "Assumption was leaning toward treating approved email as a legacy integration, but codebase inspection is required."
                }
            }
        }),
        2_000,
    );
    fold.flush();

    push(
        &mut fold,
        3,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call-list",
                "title": "list marketingiq-web/lib/approved-email/export/",
                "kind": "read",
                "status": "in_progress"
            }
        }),
        3_000,
    );
    push(
        &mut fold,
        4,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-list",
                "status": "completed"
            }
        }),
        6_000,
    );
    push(
        &mut fold,
        4,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call-search",
                "title": "search docs-renderer|magiccanvas|lib/docs",
                "kind": "search",
                "status": "in_progress"
            }
        }),
        6_000,
    );
    push(
        &mut fold,
        5,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-search",
                "status": "completed"
            }
        }),
        9_000,
    );
    fold.flush();

    // Client snapshot at mark.seq = 5: row 1 is live work with fold = None.
    let snapshot_at_5 = fold.view(false);
    assert_eq!(snapshot_at_5.rows.len(), 2);
    assert!(snapshot_at_5.rows[1].fold.is_none());
    assert_eq!(
        snapshot_at_5
            .head
            .live_work
            .as_ref()
            .map(|live| live.from.as_str()),
        Some(snapshot_at_5.rows[1].id.as_str())
    );

    // Client rests / detaches while mid-turn Trigger + AgentMessage + new live thought arrive.
    push(
        &mut fold,
        6,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 10_000,
            "update": {
                "sessionUpdate": "notice",
                "at": 10_000,
                "letter": {
                    "agentId": "sikemux",
                    "name": "Sikemux",
                    "cli": "sikemux",
                    "text": "CI completed for PR #3693",
                    "kind": "trigger",
                    "trigger": {
                        "title": "PR #3693 CI (AE Issue #9 privacy link)",
                        "prompt": "CI completed for PR #3693"
                    }
                }
            }
        }),
        10_000,
    );
    fold.flush();

    push(
        &mut fold,
        7,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 11_000,
            "update": {
                "sessionUpdate": "notice",
                "at": 11_000,
                "letter": {
                    "agentId": "agent-bellemere",
                    "name": "Bellemere",
                    "cli": "antigravity",
                    "text": "Completed the RCA, fix, tests, and local commit for Approved Email Issue #7 (Major).",
                    "kind": "message"
                }
            }
        }),
        11_000,
    );
    fold.flush();

    push(
        &mut fold,
        8,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": {
                    "type": "text",
                    "text": "Triggering parallel Bitbucket review placement on PR #3693 while deploying."
                }
            }
        }),
        12_000,
    );
    fold.flush();

    // 1) Live incremental catch_up(5)
    let mut resumed_live = snapshot_at_5.clone();
    let changes = fold
        .catch_up(5)
        .expect("catch_up(5) must succeed incrementally");
    apply_catch_up(&mut resumed_live, &changes);
    assert_eq!(resumed_live.rows.len(), 5);
    let row1_fold = resumed_live.rows[1]
        .fold
        .as_ref()
        .expect("cut-off row 1 must carry WorkFold after catch_up(5)");
    assert_eq!(row1_fold.id, resumed_live.rows[1].id);
    assert_eq!(row1_fold.calls, 2);
    assert!(row1_fold.shown.is_empty());
    assert!(resumed_live.rows[3].team.is_some());
    assert_eq!(
        resumed_live
            .head
            .live_work
            .as_ref()
            .map(|live| live.from.as_str()),
        Some(resumed_live.rows[4].id.as_str())
    );
    assert_no_leaked_unfolded_work(&resumed_live);

    // 2) Live incremental added_since(5)
    let mut resumed_added = snapshot_at_5.clone();
    let added = fold
        .added_since(5)
        .expect("added_since(5) must succeed incrementally");
    apply_catch_up(&mut resumed_added, &added);
    assert_eq!(resumed_added.rows[1].fold, resumed_live.rows[1].fold);
    assert_no_leaked_unfolded_work(&resumed_added);

    // 3) Warm fold dropped and rebuilt from replay events (`rebuilt()`) + catch_up(5)
    let mut rebuilt = Fold::new(PermissionMode::WorkspaceWrite);
    for (index, seq, kind, payload, at) in &recorded {
        rebuilt.number(*seq);
        rebuilt.apply(*index, *kind, payload, *at);
    }
    rebuilt.rebuilt();
    let mut resumed_rebuilt = snapshot_at_5;
    let rebuilt_changes = rebuilt
        .catch_up(5)
        .expect("rebuilt fold catch_up(5) must succeed incrementally");
    apply_catch_up(&mut resumed_rebuilt, &rebuilt_changes);
    assert_eq!(resumed_rebuilt.rows.len(), 5);
    assert_eq!(resumed_rebuilt.rows[1].fold, resumed_live.rows[1].fold);
    assert_no_leaked_unfolded_work(&resumed_rebuilt);
}

#[test]
fn catch_up_delivers_work_stretch_and_multi_segment_settle_and_rewind_clear() {
    // 1) Quiet background wake stretch closed by a following human message must bump row.v on
    // both the trigger prompt row and assistant row for catch_up (live and rebuilt).
    let mut recorded: Vec<(u64, u64, ChatEventKind, Value, u64)> = Vec::new();
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    let mut idx = 0u64;
    let mut push = |fold: &mut Fold, seq: u64, kind: ChatEventKind, payload: Value, at: u64| {
        fold.number(seq);
        fold.apply(idx, kind, &payload, at);
        recorded.push((idx, seq, kind, payload, at));
        idx += 1;
    };

    push(
        &mut fold,
        1,
        ChatEventKind::Ready,
        json!({ "sessionId": ROOT, "capabilities": {}, "setup": {} }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::Prompt,
        json!({ "text": "Start watching CI", "paths": [], "at": 1_000 }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::TurnStarted,
        json!({ "at": 1_000 }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::SessionUpdate,
        json!({ "sessionId": ROOT, "update": say("agent_message_chunk", "Watching.") }),
        1_500,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn", "at": 2_000 }),
        2_000,
    );
    fold.flush();

    // Background trigger arrives and agent runs a tool silently (still live at seq = 2).
    push(
        &mut fold,
        2,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 3_000,
            "update": {
                "sessionUpdate": "notice",
                "at": 3_000,
                "letter": {
                    "agentId": "sikemux",
                    "name": "Sikemux",
                    "cli": "sikemux",
                    "text": "CI failed",
                    "kind": "trigger",
                    "trigger": { "title": "CI", "prompt": "CI failed" }
                }
            }
        }),
        3_000,
    );
    push(
        &mut fold,
        2,
        ChatEventKind::TurnStarted,
        json!({ "at": 3_000 }),
        3_000,
    );
    push(
        &mut fold,
        2,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "bg-read",
                "title": "read log",
                "kind": "read",
                "status": "completed"
            }
        }),
        4_000,
    );
    fold.flush();
    let snap_2 = fold.view(false);
    assert!(snap_2.rows[2].fold.is_none());
    assert!(snap_2.rows[3].fold.is_none());

    // Human steer arrives at seq = 3 -> cuts off the background wake and wraps rows 2..=3 in a WorkStretch.
    push(
        &mut fold,
        3,
        ChatEventKind::Prompt,
        json!({ "text": "Pause and check deploy", "paths": [], "at": 5_000, "messageId": "steer-1" }),
        5_000,
    );
    fold.flush();

    let mut resumed_live = snap_2.clone();
    apply_catch_up(
        &mut resumed_live,
        &fold.catch_up(2).expect("stretch catch_up(2)"),
    );
    assert!(
        resumed_live.rows[2].fold.is_some(),
        "wake trigger row must receive its WorkStretch fold on catch_up"
    );
    assert!(
        resumed_live.rows[3]
            .fold
            .as_ref()
            .and_then(|f| f.stretch.as_ref())
            .is_some(),
        "wake assistant row must receive its WorkStretch fold on catch_up"
    );
    assert_no_leaked_unfolded_work(&resumed_live);

    // Same via rebuilt() + catch_up(2)
    let mut rebuilt = Fold::new(PermissionMode::WorkspaceWrite);
    for (index, seq, kind, payload, at) in &recorded {
        rebuilt.number(*seq);
        rebuilt.apply(*index, *kind, payload, *at);
    }
    rebuilt.rebuilt();
    let mut resumed_rebuilt = snap_2;
    apply_catch_up(
        &mut resumed_rebuilt,
        &rebuilt.catch_up(2).expect("rebuilt stretch catch_up(2)"),
    );
    assert_eq!(resumed_rebuilt.rows[2].fold, resumed_live.rows[2].fold);
    assert_eq!(resumed_rebuilt.rows[3].fold, resumed_live.rows[3].fold);
    assert_no_leaked_unfolded_work(&resumed_rebuilt);

    // 2) Rewinding the steer row dissolves the stretch (clear_folds) and must bump row.v so
    // catch_up(3) delivers the cleared fold on the wake prompt row.
    let snap_3 = fold.view(false);
    assert!(snap_3.rows[2].fold.is_some());
    fold.number(4);
    fold.rewind("steer-1");
    fold.flush();
    let mut after_rewind = snap_3;
    apply_catch_up(
        &mut after_rewind,
        &fold.catch_up(3).expect("rewind catch_up(3)"),
    );
    assert_eq!(after_rewind.rows.len(), 4);
    assert!(
        after_rewind.rows[2].fold.is_none(),
        "clearing fold on rewind must bump row.v so catch_up delivers fold: None"
    );
}

#[test]
fn catch_up_after_status_stop_settles_earlier_live_segments() {
    // A multi-segment live run where Status(stopped) flips running=false without touching the
    // earlier pre-text segment must still bump row.v on earlier segments so catch_up delivers
    // settled folds/meta.
    let mut recorded: Vec<(u64, u64, ChatEventKind, Value, u64)> = Vec::new();
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    let mut idx = 0u64;
    let mut push = |fold: &mut Fold, seq: u64, kind: ChatEventKind, payload: Value, at: u64| {
        fold.number(seq);
        fold.apply(idx, kind, &payload, at);
        recorded.push((idx, seq, kind, payload, at));
        idx += 1;
    };

    push(
        &mut fold,
        1,
        ChatEventKind::Ready,
        json!({ "sessionId": ROOT, "capabilities": {}, "setup": {} }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::Prompt,
        json!({ "text": "Inspect both files", "paths": [], "at": 1_000 }),
        1_000,
    );
    push(
        &mut fold,
        1,
        ChatEventKind::TurnStarted,
        json!({ "at": 1_000 }),
        1_000,
    );
    push(
        &mut fold,
        2,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "read a.rs",
                "kind": "read",
                "status": "completed"
            }
        }),
        2_000,
    );
    push(
        &mut fold,
        2,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": chunk("Short note.", "seg1")
        }),
        3_000,
    );
    push(
        &mut fold,
        3,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "t2",
                "title": "read b.rs",
                "kind": "read",
                "status": "completed"
            }
        }),
        4_000,
    );
    push(
        &mut fold,
        3,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "update": chunk("This is a much longer final answer covering both files in detail.", "seg2")
        }),
        5_000,
    );
    fold.flush();

    let snap_3 = fold.view(false);
    assert_eq!(snap_3.rows.len(), 5);
    assert_eq!(snap_3.rows[2].fold.as_ref().unwrap().shown, vec![0]);

    // Status(stopped) at seq = 4 ends running without mutating row 1/2/3/4 directly.
    push(
        &mut fold,
        4,
        ChatEventKind::Status,
        json!({ "state": "stopped", "reason": "requested" }),
        6_000,
    );
    fold.flush();

    let mut resumed_live = snap_3.clone();
    apply_catch_up(
        &mut resumed_live,
        &fold.catch_up(3).expect("status stop catch_up(3)"),
    );
    assert_eq!(
        resumed_live.rows[2].fold.as_ref().unwrap().shown,
        Vec::<u64>::new(),
        "settled reply_from folds shorter earlier text under the longer final reply"
    );
    assert!(resumed_live.rows[4].meta.is_some());
    assert_no_leaked_unfolded_work(&resumed_live);

    let mut rebuilt = Fold::new(PermissionMode::WorkspaceWrite);
    for (index, seq, kind, payload, at) in &recorded {
        rebuilt.number(*seq);
        rebuilt.apply(*index, *kind, payload, *at);
    }
    rebuilt.rebuilt();
    let mut resumed_rebuilt = snap_3;
    apply_catch_up(
        &mut resumed_rebuilt,
        &rebuilt
            .catch_up(3)
            .expect("rebuilt status stop catch_up(3)"),
    );
    assert_eq!(resumed_rebuilt.rows[2].fold, resumed_live.rows[2].fold);
    assert_eq!(resumed_rebuilt.rows[4].meta, resumed_live.rows[4].meta);
    assert_no_leaked_unfolded_work(&resumed_rebuilt);
}

#[test]
fn permission_policy_head_delta_sets_and_clears() {
    use sikemux_view::org_catalog::PermissionPolicyLock;

    let mut chat = Chat::new();
    let lock = PermissionPolicyLock {
        max_mode: PermissionMode::WorkspaceWrite,
        locked_modes: vec![PermissionMode::Auto, PermissionMode::Bypass],
        reason: Some("Disabled by Acme policy".into()),
        org_name: Some("Acme".into()),
        unchecked: false,
    };
    chat.fold.set_permission_policy(Some(lock.clone()));
    let set_changes = chat.fold.flush();
    assert_eq!(chat.head().permission_policy.as_ref(), Some(&lock));
    assert!(set_changes.iter().any(|change| matches!(
        change,
        ChatChange::Head { set, .. } if set.get("permissionPolicy").is_some_and(|v| !v.is_null())
    )));

    chat.fold.set_permission_policy(None);
    let clear_changes = chat.fold.flush();
    assert!(chat.head().permission_policy.is_none());
    assert!(clear_changes.iter().any(|change| matches!(
        change,
        ChatChange::Head { set, .. } if set.get("permissionPolicy") == Some(&Value::Null)
    )));
}

#[test]
fn page_of_before_mid_turn_keeps_trigger_thinking_and_tool_calls_folded() {
    let trigger_text = concat!(
        "<agent-message from=\"Trigger\" agent-id=\"trigger\" cli=\"sikemux\" ",
        "note=\"Trigger fired.\">\n",
        "Daily 16:15 IST Post-Market Case Study & Paper Ledger (citadel)\n",
        "</agent-message>"
    );
    let tool_done = |id: &str, title: &str, kind: &str, path: Option<&str>, at: u64| {
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": title,
            "kind": kind,
            "status": "completed",
        });
        if let Some(path) = path {
            update["locations"] = json!([{ "path": path }]);
        }
        ChatEvent {
            kind: ChatEventKind::SessionUpdate,
            payload: json!({ "sessionId": ROOT, "at": at, "update": update }),
        }
    };
    let events: Vec<(u64, ChatEvent)> = vec![
        (
            10,
            ChatEvent {
                kind: ChatEventKind::Prompt,
                payload: json!({ "text": trigger_text, "paths": [], "at": 1_000 }),
            },
        ),
        (
            11,
            ChatEvent {
                kind: ChatEventKind::TurnStarted,
                payload: json!({ "at": 1_005 }),
            },
        ),
        (
            12,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 1_010,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-487",
                        "content": { "type": "text", "text": "Trigger activation for the post-market case study" }
                    }
                }),
            },
        ),
        (
            13,
            tool_done("t1", "ssh citadel 'status'", "execute", None, 2_000),
        ),
        (
            14,
            tool_done(
                "t2",
                "Read paper_journal.md",
                "read",
                Some("/repo/docs/paper_journal.md"),
                3_000,
            ),
        ),
        (
            15,
            tool_done(
                "t3",
                "Read paper_journal.md",
                "read",
                Some("/repo/docs/paper_journal.md"),
                4_000,
            ),
        ),
        (
            20,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 5_000,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-493",
                        "content": { "type": "text", "text": "Archive and shadow services" }
                    }
                }),
            },
        ),
        (
            21,
            tool_done("t4", "ssh citadel 'tail'", "execute", None, 6_000),
        ),
        (
            22,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 7_000,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "messageId": "step-547",
                        "content": { "type": "text", "text": "Published GoTrade Day 15 Case Study." }
                    }
                }),
            },
        ),
        (
            23,
            ChatEvent {
                kind: ChatEventKind::TurnCompleted,
                payload: json!({ "stopReason": "end_turn", "at": 8_000 }),
            },
        ),
    ];

    let mut live = Fold::new(PermissionMode::WorkspaceWrite);
    for (index, event) in &events {
        let at = event.payload["at"].as_u64().unwrap_or_default();
        live.apply(*index, event.kind, &event.payload, at);
    }
    live.flush();

    // Case 1: `events` covers the whole turn, and the client pages back before mid-turn index 20.
    // Settling must happen before filtering so the trigger prompt + step-487 rows carry the full
    // unified WorkFold matching the tail instead of leaking unfolded.
    let page = live.page_of(&events, PageOf::Before(20), PAGE_BYTES, None, None, None);
    assert_eq!(page.rows.len(), 2);
    let prompt_fold = page.rows[0]
        .fold
        .as_ref()
        .expect("trigger prompt absorbed into fold");
    let first_work_fold = page.rows[1]
        .fold
        .as_ref()
        .expect("pre-split thinking and tool calls must stay folded");
    assert_eq!(prompt_fold.id, first_work_fold.id);
    assert_eq!(first_work_fold.calls, 4);
    assert!(first_work_fold.stretch.is_some());
    assert!(first_work_fold.took.is_some());

    // Case 2: even when a monstrous turn had to be cut at `before = 20` (events end before 20),
    // `page_of` knows newer rows exist at >= 20 and must still fold step-487 instead of leaking it.
    let cut_events: Vec<(u64, ChatEvent)> = events
        .iter()
        .filter(|(index, _)| *index < 20)
        .cloned()
        .collect();
    let cut_page = live.page_of(
        &cut_events,
        PageOf::Before(20),
        PAGE_BYTES,
        None,
        None,
        None,
    );
    assert_eq!(cut_page.rows.len(), 2);
    assert!(
        cut_page.rows[1].fold.is_some(),
        "cut mid-turn page before newer rows must not leak unfolded thinking/tool calls"
    );
}

#[test]
fn page_of_before_mid_turn_live_turn_stays_unsettled() {
    let trigger_text = concat!(
        "<agent-message from=\"Trigger\" agent-id=\"trigger\">\n",
        "Daily 16:15 IST Post-Market Case Study & Paper Ledger (citadel)\n\n",
        "Run post-market check.\n",
        "</agent-message>"
    );
    let tool_done = |id: &str, title: &str, at: u64| ChatEvent {
        kind: ChatEventKind::SessionUpdate,
        payload: json!({
            "sessionId": ROOT,
            "at": at,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "title": title,
                "kind": "execute",
                "status": "completed",
            }
        }),
    };
    let events: Vec<(u64, ChatEvent)> = vec![
        (
            10,
            ChatEvent {
                kind: ChatEventKind::Prompt,
                payload: json!({ "text": trigger_text, "paths": [], "at": 1_000 }),
            },
        ),
        (
            11,
            ChatEvent {
                kind: ChatEventKind::TurnStarted,
                payload: json!({ "at": 1_005 }),
            },
        ),
        (
            12,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 1_010,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-1",
                        "content": { "type": "text", "text": "Checking citadel first." }
                    }
                }),
            },
        ),
        (13, tool_done("t1", "ssh citadel 'status'", 2_000)),
        (
            20,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 5_000,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-2",
                        "content": { "type": "text", "text": "Still streaming work." }
                    }
                }),
            },
        ),
        (21, tool_done("t2", "ssh citadel 'tail'", 6_000)),
    ];

    let mut live = Fold::new(PermissionMode::WorkspaceWrite);
    for (index, event) in &events {
        let at = event.payload["at"].as_u64().unwrap_or_default();
        live.apply(*index, event.kind, &event.payload, at);
    }
    live.flush();
    assert!(live.head.running);

    let full_page = live.page_of(&events, PageOf::Before(20), PAGE_BYTES, None, None, None);
    assert_eq!(full_page.rows.len(), 2);
    assert!(
        full_page.rows[0].fold.is_none() && full_page.rows[1].fold.is_none(),
        "live streaming turn must not be falsely settled on full-turn PageOf::Before"
    );

    let cut_events: Vec<(u64, ChatEvent)> = events
        .iter()
        .filter(|(index, _)| *index < 20)
        .cloned()
        .collect();
    let cut_page = live.page_of(
        &cut_events,
        PageOf::Before(20),
        PAGE_BYTES,
        None,
        None,
        None,
    );
    assert_eq!(cut_page.rows.len(), 2);
    assert!(
        cut_page.rows[0].fold.is_none() && cut_page.rows[1].fold.is_none(),
        "live streaming turn must not be falsely settled on cut mid-turn PageOf::Before"
    );
}

#[test]
fn page_of_before_mid_turn_unfollowed_failed_last_turn_stays_open() {
    let tool_done = |id: &str, title: &str, at: u64| ChatEvent {
        kind: ChatEventKind::SessionUpdate,
        payload: json!({
            "sessionId": ROOT,
            "at": at,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "title": title,
                "kind": "execute",
                "status": "completed",
            }
        }),
    };
    let events: Vec<(u64, ChatEvent)> = vec![
        (
            10,
            ChatEvent {
                kind: ChatEventKind::Prompt,
                payload: json!({ "text": "Run the check", "paths": [], "at": 1_000 }),
            },
        ),
        (
            11,
            ChatEvent {
                kind: ChatEventKind::TurnStarted,
                payload: json!({ "at": 1_005 }),
            },
        ),
        (
            12,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 1_010,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-1",
                        "content": { "type": "text", "text": "Starting check." }
                    }
                }),
            },
        ),
        (13, tool_done("t1", "ssh citadel 'status'", 2_000)),
        (
            20,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 5_000,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-2",
                        "content": { "type": "text", "text": "About to fail." }
                    }
                }),
            },
        ),
        (21, tool_done("t2", "ssh citadel 'tail'", 6_000)),
        (
            22,
            ChatEvent {
                kind: ChatEventKind::Error,
                payload: json!({ "message": "connection reset", "at": 7_000 }),
            },
        ),
    ];

    let mut live = Fold::new(PermissionMode::WorkspaceWrite);
    for (index, event) in &events {
        let at = event.payload["at"].as_u64().unwrap_or_default();
        live.apply(*index, event.kind, &event.payload, at);
    }
    live.flush();
    assert!(!live.head.running);
    assert!(
        live.main.rows.iter().all(|row| row.msg.fold.is_none()),
        "unfollowed failed last turn stays open in live fold"
    );

    let full_page = live.page_of(&events, PageOf::Before(20), PAGE_BYTES, None, None, None);
    assert_eq!(full_page.rows.len(), 2);
    assert!(
        full_page.rows[0].fold.is_none() && full_page.rows[1].fold.is_none(),
        "unfollowed failed last turn must stay open on full-turn PageOf::Before"
    );

    let cut_events: Vec<(u64, ChatEvent)> = events
        .iter()
        .filter(|(index, _)| *index < 20)
        .cloned()
        .collect();
    let cut_page = live.page_of(
        &cut_events,
        PageOf::Before(20),
        PAGE_BYTES,
        None,
        None,
        None,
    );
    assert_eq!(cut_page.rows.len(), 2);
    assert!(
        cut_page.rows[0].fold.is_none() && cut_page.rows[1].fold.is_none(),
        "unfollowed failed last turn must stay open on cut mid-turn PageOf::Before"
    );
}

#[test]
fn mid_turn_steer_cutting_off_thinking_folds_shut_and_never_stays_open() {
    // Reproduces Task #4484 (Kishore's 2026-12-30 05:30 IST live @Chief transcript):
    // Prompt -> Thought + memory_list (in_progress) -> mid-turn steer #1 -> tool_call_update
    // (completed) -> mid-turn steer #2 -> 4 thought chunks (0 tools, 0 reply) -> mid-turn steer #3.
    // The cut-off thinking run (15s, 0 calls) carries thought: true but MUST have stays_open: false
    // so Quiet mode folds it shut behind `Worked for 15s >` instead of leaking unfolded thoughts.
    let mut recorded: Vec<(u64, u64, ChatEventKind, Value, u64)> = Vec::new();
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    let mut idx = 0u64;
    let mut seq = 0u64;
    let mut push = |fold: &mut Fold, kind: ChatEventKind, payload: Value, at: u64| -> u64 {
        seq += 1;
        fold.number(seq);
        fold.apply(idx, kind, &payload, at);
        recorded.push((idx, seq, kind, payload, at));
        idx += 1;
        seq
    };

    push(
        &mut fold,
        ChatEventKind::Prompt,
        json!({
            "text": "also this queuing shit stil there bruv, why not comes in as steered",
            "paths": ["/tmp/pasted-1.png"],
            "at": 1_798_588_818_490u64,
            "startsTurn": true,
        }),
        1_798_588_818_490,
    );
    push(
        &mut fold,
        ChatEventKind::TurnStarted,
        json!({ "at": 1_798_588_818_510u64 }),
        1_798_588_818_510,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_588_827_389u64,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "messageId": "step-53709",
                "content": { "type": "text", "text": "Checking active steering work." },
            }
        }),
        1_798_588_827_389,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_588_829_165u64,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call-mem-1",
                "title": "mcp__sikemux-tools__memory_list",
                "kind": "other",
                "status": "in_progress",
            }
        }),
        1_798_588_829_165,
    );
    push(
        &mut fold,
        ChatEventKind::Prompt,
        json!({
            "text": "ive seen this for triggers, agent messages, and other shi as well bruv.",
            "paths": [],
            "at": 1_798_588_830_942u64,
        }),
        1_798_588_830_942,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_588_830_943u64,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-mem-1",
                "title": "mcp__sikemux-tools__memory_list",
                "status": "completed",
            }
        }),
        1_798_588_830_943,
    );
    push(
        &mut fold,
        ChatEventKind::Prompt,
        json!({
            "text": "fix that shit.",
            "paths": [],
            "at": 1_798_588_833_176u64,
        }),
        1_798_588_833_176,
    );
    let mut seq_while_thinking = 0;
    for (at, thought) in [
        (
            1_798_588_836_951u64,
            "Visual artifact analysis reveals active chat sessions running specialized model.",
        ),
        (
            1_798_588_839_481u64,
            "Initial hypothesis targets the steering queue path.",
        ),
        (
            1_798_588_842_450u64,
            "Auditing recent commit history for delivery changes.",
        ),
        (
            1_798_588_846_109u64,
            "Checking previous commit history for trigger routing.",
        ),
    ] {
        seq_while_thinking = push(
            &mut fold,
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": ROOT,
                "at": at,
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "messageId": "step-53711",
                    "content": { "type": "text", "text": thought },
                }
            }),
            at,
        );
    }
    fold.flush();
    let snapshot_while_thinking = fold.view(false);
    assert!(snapshot_while_thinking.rows[4].fold.is_none());
    assert_eq!(
        snapshot_while_thinking
            .head
            .live_work
            .as_ref()
            .map(|live| live.from.as_str()),
        Some(snapshot_while_thinking.rows[4].id.as_str()),
    );

    // Mid-turn steer cuts off the thinking-only run after 14,988 ms (~15s).
    push(
        &mut fold,
        ChatEventKind::Prompt,
        json!({
            "text": "see bruv.",
            "paths": ["/tmp/pasted-2.png"],
            "at": 1_798_588_848_164u64,
        }),
        1_798_588_848_164,
    );
    fold.flush();

    let assert_chief_rows = |view: &ChatView, label: &str| {
        assert_no_leaked_unfolded_work(view);
        let first = view.rows[1]
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: first run must fold"));
        assert_eq!(first.calls, 1, "{label}");
        assert_eq!(first.took, Some(12_452), "{label}");
        assert!(!first.thought, "{label}");

        let cut_thinking = view.rows[4]
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: cut-off thinking run must fold"));
        assert_eq!(cut_thinking.calls, 0, "{label}");
        assert_eq!(cut_thinking.took, Some(14_988), "{label}");
        assert!(cut_thinking.shown.is_empty(), "{label}");
        assert!(cut_thinking.thought, "{label}");
    };

    assert_chief_rows(&fold.view(false), "live mid-turn");

    // Incremental catch_up across the mid-turn steer delivers the shut fold.
    let mut caught_up = snapshot_while_thinking.clone();
    let changes = fold
        .catch_up(seq_while_thinking)
        .expect("catch_up after mid-turn steer");
    apply_catch_up(&mut caught_up, &changes);
    assert_chief_rows(&caught_up, "live catch_up");

    // Finish the turn with tools + final reply + TurnCompleted(EndTurn).
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_588_851_420u64,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call-task-1",
                "title": "mcp__sikemux-tools__task",
                "kind": "other",
                "status": "completed",
            }
        }),
        1_798_588_851_420,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_588_860_000u64,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "step-53712",
                "content": { "type": "text", "text": "Spawning the fix worker now." },
            }
        }),
        1_798_588_860_000,
    );
    push(
        &mut fold,
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn", "at": 1_798_588_861_000u64 }),
        1_798_588_861_000,
    );
    fold.flush();
    assert_chief_rows(&fold.view(false), "after turn_completed");

    // Rebuilt from raw events matches live.
    let mut rebuilt = Fold::new(PermissionMode::WorkspaceWrite);
    for (event_idx, event_seq, kind, payload, at) in &recorded {
        rebuilt.number(*event_seq);
        rebuilt.apply(*event_idx, *kind, payload, *at);
    }
    rebuilt.rebuilt();
    assert_chief_rows(&rebuilt.view(false), "rebuilt");

    // Catch-up from the pre-steer seq on a rebuilt fold also delivers the shut fold.
    let mut rebuilt_caught = snapshot_while_thinking;
    let rebuilt_changes = rebuilt
        .catch_up(seq_while_thinking)
        .expect("rebuilt catch_up");
    apply_catch_up(&mut rebuilt_caught, &rebuilt_changes);
    assert_chief_rows(&rebuilt_caught, "rebuilt catch_up");
}

#[test]
fn completed_zero_tool_thinking_turn_folds_shut_over_reply() {
    // Reproduces Task #4527 (Kishore's 2026-12-30 17:10 IST Work Space @Chief transcript,
    // 4d12430d-93bb-4d8d-9344-657c6470ba6b.jsonl L29514-L29530):
    // Previous turn (@Shigeru wake + 2 tool calls + thought + "Compacted...") folded cleanly,
    // followed by a completed 0-tool-call turn (TurnStarted -> 3 thought chunks -> final reply ->
    // TurnCompleted(end_turn), 14,375 ms). That turn must fold shut behind `Worked for 14s >`
    // with thinking hidden (excluded from `shown`) and zero `staysOpen` bypass.
    let mut recorded: Vec<(u64, u64, ChatEventKind, Value, u64)> = Vec::new();
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    let mut idx = 0u64;
    let mut seq = 0u64;
    let mut push = |fold: &mut Fold, kind: ChatEventKind, payload: Value, at: u64| -> u64 {
        seq += 1;
        fold.number(seq);
        fold.apply(idx, kind, &payload, at);
        recorded.push((idx, seq, kind, payload, at));
        idx += 1;
        seq
    };

    // Turn 1: @Shigeru message -> 2 tool calls -> thought -> "Compacted..."
    push(
        &mut fold,
        ChatEventKind::Prompt,
        json!({
            "text": "<agent-message from=\"@Shigeru\" agent-id=\"agent-8ff254526f7f423da615a5edba43420e\" cli=\"claude\">\nCIQ-1654 is held until your #10084 ping. CIQ-1655 and CIQ-1656 pass every check.\n</agent-message>",
            "paths": [],
            "at": 1_798_630_696_000u64,
            "startsTurn": true,
        }),
        1_798_630_696_000,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_716_257u64,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call_agent_list",
                "name": "mcp_sikemux-tools_agent",
                "title": "mcp__sikemux-tools__agent",
                "kind": "other",
                "status": "in_progress",
                "args": { "action": "list" },
                "rawInput": { "action": "list" },
            }
        }),
        1_798_630_716_257,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_716_309u64,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_agent_list",
                "title": "mcp__sikemux-tools__agent",
                "status": "completed",
            }
        }),
        1_798_630_716_309,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_716_310u64,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call_trigger_list",
                "name": "mcp_sikemux-tools_trigger",
                "title": "mcp__sikemux-tools__trigger",
                "kind": "other",
                "status": "in_progress",
                "args": { "action": "list" },
                "rawInput": { "action": "list" },
            }
        }),
        1_798_630_716_310,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_716_316u64,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_trigger_list",
                "title": "mcp__sikemux-tools__trigger",
                "status": "completed",
            }
        }),
        1_798_630_716_316,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_722_477u64,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "messageId": "step-15183",
                "content": { "type": "text", "text": "Task execution aligns with the timeline.\n\n" },
            }
        }),
        1_798_630_722_477,
    );
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_723_002u64,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "step-15183",
                "content": {
                    "type": "text",
                    "text": "Compacted. Waiting on Trigger `12317` (Rundeck `#10084` `marketingiq-worker` DEV rollout at `17:11 IST`).",
                },
            }
        }),
        1_798_630_723_002,
    );

    // Turn 2 (17:10 IST leak): TurnStarted -> 3 thought chunks -> final reply -> TurnCompleted.
    push(
        &mut fold,
        ChatEventKind::TurnStarted,
        json!({ "at": 1_798_630_723_553u64 }),
        1_798_630_723_553,
    );
    let mut seq_mid_thought = 0;
    for (at, thought) in [
        (
            1_798_630_729_923u64,
            "Target validation shows successful execution on CIQ-1655 and CIQ-1656. The web app generation for CIQ-1654 properly renders the artwork without redundant text or duplicate headings.\n\n",
        ),
        (
            1_798_630_732_870u64,
            "Reviewing the flagged heading implementation reveals a stylized bold table cell lacking explicit semantic roles. Deferring the final acceptance notice until the scheduled validation trigger fires.\n\n",
        ),
        (
            1_798_630_735_834u64,
            "Scheduled triggers remain pending for the upcoming verification window. Output suppressed to avoid redundant updates while awaiting the automated build cycle.\n\n",
        ),
    ] {
        seq_mid_thought = push(
            &mut fold,
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": ROOT,
                "at": at,
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "messageId": "step-15185",
                    "content": { "type": "text", "text": thought },
                }
            }),
            at,
        );
    }
    fold.flush();
    let mid_thought_snapshot = fold.view(false);
    let zero_tool_row_idx = mid_thought_snapshot.rows.len() - 1;
    assert!(
        mid_thought_snapshot.rows[zero_tool_row_idx].fold.is_none(),
        "live thinking before reply streams through live_work, not a settled fold",
    );

    // Reply streams: pre-text thinking folds above the reply with thought excluded from `shown`.
    push(
        &mut fold,
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": ROOT,
            "at": 1_798_630_737_243u64,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "step-15185",
                "content": {
                    "type": "text",
                    "text": "Holding for Rundeck `#10084` (`marketingiq-worker` DEV deploy check at `17:11 IST`) before waking `@Shigeru` to finish the `CIQ-1654` worker-path hero check.",
                },
            }
        }),
        1_798_630_737_243,
    );
    fold.flush();
    let streaming_view = fold.view(false);
    assert_no_leaked_unfolded_work(&streaming_view);
    let streaming_fold = streaming_view.rows[zero_tool_row_idx]
        .fold
        .as_ref()
        .expect("streaming 0-tool reply folds pre-text thinking");
    assert_eq!(streaming_fold.calls, 0);
    assert!(streaming_fold.thought);
    assert_eq!(streaming_fold.from, 1);
    assert_eq!(streaming_fold.shown, vec![1]);

    // Turn completes after 14,375 ms (~14s).
    push(
        &mut fold,
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn", "at": 1_798_630_737_928u64 }),
        1_798_630_737_928,
    );
    fold.flush();

    let assert_1710_view = |view: &ChatView, label: &str| {
        assert_no_leaked_unfolded_work(view);
        assert!(
            view.head.live_work.is_none(),
            "{label}: completed turn has no live_work"
        );
        let prev_fold = view.rows[zero_tool_row_idx - 1]
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: previous 2-tool turn must fold"));
        assert_eq!(prev_fold.calls, 2, "{label}");
        assert!(!prev_fold.thought, "{label}");

        let zero_row = &view.rows[zero_tool_row_idx];
        assert_eq!(zero_row.parts.len(), 2, "{label}: [Thought, Text]");
        assert!(matches!(zero_row.parts[0], ChatPart::Thought { .. }));
        assert!(matches!(zero_row.parts[1], ChatPart::Text { .. }));
        let done_fold = zero_row
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: completed 0-tool turn must carry WorkFold"));
        assert_eq!(done_fold.id, zero_row.id, "{label}");
        assert_eq!(done_fold.calls, 0, "{label}");
        assert_eq!(done_fold.took, Some(14_375), "{label}");
        assert!(done_fold.thought, "{label}");
        assert!(!done_fold.stopped, "{label}");
        assert!(done_fold.stretch.is_none(), "{label}");
        assert_eq!(done_fold.from, 1, "{label}");
        assert_eq!(
            done_fold.shown,
            vec![1],
            "{label}: only the reply is shown while folded; thinking at index 0 stays tucked",
        );
        let wire = serde_json::to_value(done_fold).expect("serialize done_fold");
        assert!(
            wire.get("staysOpen").is_none(),
            "{label}: WorkFold wire JSON must never emit staysOpen",
        );
    };

    assert_1710_view(&fold.view(false), "live completed");

    let mut caught_up = mid_thought_snapshot.clone();
    let changes = fold
        .catch_up(seq_mid_thought)
        .expect("catch_up from mid-thought to completed 0-tool turn");
    apply_catch_up(&mut caught_up, &changes);
    assert_1710_view(&caught_up, "live catch_up");

    let mut rebuilt = Fold::new(PermissionMode::WorkspaceWrite);
    for (event_idx, event_seq, kind, payload, at) in &recorded {
        rebuilt.number(*event_seq);
        rebuilt.apply(*event_idx, *kind, payload, *at);
    }
    rebuilt.rebuilt();
    assert_1710_view(&rebuilt.view(false), "rebuilt");

    let mut rebuilt_caught = mid_thought_snapshot;
    let rebuilt_changes = rebuilt.catch_up(seq_mid_thought).expect("rebuilt catch_up");
    apply_catch_up(&mut rebuilt_caught, &rebuilt_changes);
    assert_1710_view(&rebuilt_caught, "rebuilt catch_up");
}

#[test]
fn zero_tool_thinking_variants_fold_shut() {
    // 1. Single-segment thinking-only turn over a user prompt folds shut while streaming and
    // once completed with EndTurn.
    let mut pure = Chat::new();
    pure.at(1_000)
        .prompt(json!({ "text": "Will the shop lose its cart?", "paths": [], "at": 1_000 }))
        .at(1_010)
        .turn_started()
        .at(2_000)
        .update(say(
            "agent_thought_chunk",
            "The cart lives in browser storage.",
        ))
        .at(3_000)
        .update(say(
            "agent_message_chunk",
            "No. The cart stays in the browser.",
        ));
    let streaming_fold = pure.rows()[1]
        .fold
        .clone()
        .expect("streaming reply folds pre-text thinking");
    assert!(streaming_fold.thought);
    assert_eq!(streaming_fold.calls, 0);
    assert_eq!(streaming_fold.shown, vec![1]);
    pure.at(4_000).turn_completed(Some("end_turn"));
    let done_fold = pure.rows()[1]
        .fold
        .clone()
        .expect("completed thinking-only turn carries WorkFold");
    assert!(done_fold.thought);
    assert_eq!(done_fold.calls, 0);
    assert_eq!(done_fold.shown, vec![1]);
    assert_eq!(done_fold.took, Some(3_000));

    // 2. Live [Thought, interim Text] followed by a second segment (Tool row) stays folded
    // above its interim text while live_work moves to the trailing tool segment.
    let mut multi = Fold::new(PermissionMode::WorkspaceWrite);
    multi.number(1);
    multi.apply(
        0,
        ChatEventKind::Prompt,
        &json!({ "text": "Check logs", "paths": [], "at": 1_000 }),
        1_000,
    );
    multi.number(2);
    multi.apply(
        1,
        ChatEventKind::TurnStarted,
        &json!({ "at": 1_010 }),
        1_010,
    );
    multi.number(3);
    multi.apply(
        2,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": ROOT,
            "at": 2_000,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "messageId": "m1",
                "content": { "type": "text", "text": "Need to inspect logs." }
            }
        }),
        2_000,
    );
    multi.number(4);
    multi.apply(
        3,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": ROOT,
            "at": 2_500,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "type": "text", "text": "Checking the logs now." }
            }
        }),
        2_500,
    );
    multi.flush();
    let mut client = multi.view(false);
    assert_no_leaked_unfolded_work(&client);
    assert_eq!(
        client.rows[1].fold.as_ref().expect("pre-text fold").shown,
        vec![1],
    );

    multi.number(5);
    multi.apply(
        4,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": ROOT,
            "at": 2_900,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "messageId": "m2",
                "content": { "type": "text", "text": "Reading the log file." }
            }
        }),
        2_900,
    );
    multi.number(6);
    multi.apply(
        5,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": ROOT,
            "at": 3_000,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "Read",
                "kind": "read",
                "status": "in_progress",
            }
        }),
        3_000,
    );
    multi.flush();
    let delta = multi.catch_up(4).expect("catch_up after segment 2");
    apply_catch_up(&mut client, &delta);
    assert_no_leaked_unfolded_work(&client);
    assert_eq!(
        client.rows[1].fold.as_ref().expect("seg 0 fold").shown,
        vec![1],
    );

    // 3. Live [Thought, interim Text] cut off by a mid-turn steer remains folded shut.
    let mut steered = Fold::new(PermissionMode::WorkspaceWrite);
    steered.number(1);
    steered.apply(
        0,
        ChatEventKind::Prompt,
        &json!({ "text": "Investigate", "paths": [], "at": 1_000 }),
        1_000,
    );
    steered.number(2);
    steered.apply(
        1,
        ChatEventKind::TurnStarted,
        &json!({ "at": 1_010 }),
        1_010,
    );
    steered.number(3);
    steered.apply(
        2,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": ROOT,
            "at": 2_000,
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "messageId": "m1",
                "content": { "type": "text", "text": "Starting investigation." }
            }
        }),
        2_000,
    );
    steered.number(4);
    steered.apply(
        3,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": ROOT,
            "at": 2_500,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "type": "text", "text": "Looking into it." }
            }
        }),
        2_500,
    );
    steered.flush();
    let mut steered_client = steered.view(false);
    assert_no_leaked_unfolded_work(&steered_client);

    steered.number(5);
    steered.apply(
        4,
        ChatEventKind::Prompt,
        &json!({ "text": "actually check prod instead", "paths": [], "at": 3_000 }),
        3_000,
    );
    steered.flush();
    let steer_delta = steered.catch_up(4).expect("catch_up after steer");
    apply_catch_up(&mut steered_client, &steer_delta);
    assert_no_leaked_unfolded_work(&steered_client);
    let steered_fold = steered_client.rows[1].fold.as_ref().expect("steered fold");
    assert!(steered_fold.thought);
    assert_eq!(steered_fold.shown, vec![1]);

    // 4. Cancelled thinking turn, silent `-` thinking turn, mid-turn trigger cutoff,
    // agent_send-only turn, and Thought + page_show + Reply all fold shut cleanly.
    let mut stopped = Chat::running();
    stopped
        .at(2_000)
        .update(say("agent_thought_chunk", "Halfway through thinking."))
        .at(5_000)
        .turn_completed(Some("cancelled"));
    let stopped_fold = stopped.rows()[0].fold.clone().expect("stopped fold");
    assert!(stopped_fold.stopped && stopped_fold.thought && stopped_fold.shown.is_empty());

    let mut silent = Chat::running();
    silent
        .at(2_000)
        .update(say("agent_thought_chunk", "Nothing to say."))
        .update(say("agent_message_chunk", "-"))
        .at(5_000)
        .turn_completed(Some("end_turn"));
    let silent_fold = silent.rows()[0].fold.clone().expect("silent fold");
    assert!(silent_fold.thought && silent_fold.shown.is_empty());

    let mut triggered = Chat::new();
    triggered
        .at(1_000)
        .prompt(json!({ "text": "Watch CI", "paths": [], "at": 1_000 }))
        .at(1_010)
        .turn_started()
        .at(2_000)
        .update(say("agent_thought_chunk", "Waiting on checks."))
        .at(4_000)
        .update(json!({
            "sessionUpdate": "notice",
            "at": 4_000,
            "letter": {
                "agentId": "sikemux",
                "name": "Sikemux",
                "cli": "sikemux",
                "text": "CI finished",
                "kind": "trigger",
                "trigger": { "title": "CI", "prompt": "CI finished" }
            }
        }));
    let trig_fold = triggered.rows()[1]
        .fold
        .clone()
        .expect("trigger-cut thinking fold");
    assert!(trig_fold.thought && trig_fold.shown.is_empty());

    let mut sent_only = Chat::running();
    let input = json!({ "text": "Done", "to": "agent-1", "toolSummary": "Send" });
    sent_only
        .update(say("agent_thought_chunk", "Reporting back."))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "send-1",
            "name": "mcp_sikemux-tools_agent_send",
            "title": "mcp__sikemux-tools__agent_send",
            "kind": "other",
            "status": "in_progress",
            "args": input,
            "rawInput": input,
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "send-1",
            "name": "mcp_sikemux-tools_agent_send",
            "title": "mcp__sikemux-tools__agent_send",
            "status": "completed",
            "args": input,
            "rawInput": input,
        }))
        .update(say("agent_message_chunk", "-"))
        .turn_completed(Some("end_turn"));
    let sent_fold = sent_only.rows()[0].fold.clone().expect("agent_send fold");
    assert_eq!((sent_fold.calls, sent_fold.thought), (0, true));
    assert_eq!(sent_fold.shown, vec![1]);

    let mut with_page = Chat::running();
    let page_out = json!({
        "page": { "id": "0123456789abcdef0123456789abcdef", "title": "Report" },
        "note": "shown"
    })
    .to_string();
    with_page
        .update(say("agent_thought_chunk", "Drafting page."))
        .update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "page-1",
            "title": "mcp__sikemux-tools__page_show",
            "status": "in_progress",
        }))
        .update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "page-1",
            "title": "mcp__sikemux-tools__page_show",
            "status": "completed",
            "rawOutput": page_out,
        }))
        .update(say("agent_message_chunk", "Here is the report."))
        .turn_completed(Some("end_turn"));
    let page_fold = with_page.rows()[0].fold.clone().expect("page_show fold");
    assert_eq!(page_fold.shown, vec![1, 2]);

    // 5. Mid-turn PageOf::Before cut after thinking before later tools folds shut.
    let page_events: Vec<(u64, ChatEvent)> = vec![
        (
            10,
            ChatEvent {
                kind: ChatEventKind::Prompt,
                payload: json!({ "text": "Fix it", "paths": [], "at": 1_000 }),
            },
        ),
        (
            11,
            ChatEvent {
                kind: ChatEventKind::TurnStarted,
                payload: json!({ "at": 1_010 }),
            },
        ),
        (
            12,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 2_000,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-1",
                        "content": { "type": "text", "text": "Thinking before tools." }
                    }
                }),
            },
        ),
        (
            20,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 3_000,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": "step-2",
                        "content": { "type": "text", "text": "Now running tool." }
                    }
                }),
            },
        ),
        (
            21,
            ChatEvent {
                kind: ChatEventKind::SessionUpdate,
                payload: json!({
                    "sessionId": ROOT,
                    "at": 3_500,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "t1",
                        "title": "Read",
                        "kind": "read",
                        "status": "completed",
                    }
                }),
            },
        ),
        (
            22,
            ChatEvent {
                kind: ChatEventKind::TurnCompleted,
                payload: json!({ "stopReason": "end_turn", "at": 4_000 }),
            },
        ),
    ];
    let mut settled_live = Fold::new(PermissionMode::WorkspaceWrite);
    for (event_idx, event) in &page_events {
        let at = event.payload["at"].as_u64().unwrap_or_default();
        settled_live.apply(*event_idx, event.kind, &event.payload, at);
    }
    settled_live.flush();
    let cut_events: Vec<(u64, ChatEvent)> = page_events
        .iter()
        .filter(|(event_idx, _)| *event_idx < 20)
        .cloned()
        .collect();
    let cut_page = settled_live.page_of(
        &cut_events,
        PageOf::Before(20),
        PAGE_BYTES,
        None,
        None,
        None,
    );
    let cut_fold = cut_page.rows[1]
        .fold
        .as_ref()
        .expect("cut-off thinking page row folds");
    assert!(cut_fold.thought && cut_fold.shown.is_empty());
}
