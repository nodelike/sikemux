use super::*;

fn no_files(_: &str) -> Option<String> {
    None
}

#[test]
fn the_shell_wrapper_is_taken_off_a_command() {
    assert_eq!(strip_shell("/bin/zsh -lc 'ls -a'"), "ls -a");
    assert_eq!(strip_shell("bash -c 'echo hi'"), "echo hi");
    assert_eq!(strip_shell("sh 'x'"), "x");
    assert_eq!(strip_shell("git status"), "git status");
    assert_eq!(strip_shell("shellcheck x"), "shellcheck x");
}

#[test]
fn a_terminal_command_runs_and_reports_its_output() {
    let mut items = Items::default();
    let mut item = json!({
        "type": "commandExecution", "id": "exec-1", "command": "/bin/zsh -lc 'cargo test'",
        "cwd": "/work", "status": "inProgress",
        "commandActions": [{ "type": "unknown", "command": "cargo test" }],
        "aggregatedOutput": null, "exitCode": null,
    });
    let started = items.started(&item);
    assert_eq!(started[0]["sessionUpdate"], "tool_call");
    assert_eq!(started[0]["toolCallId"], "exec-1");
    assert_eq!(started[0]["kind"], "execute");
    assert_eq!(started[0]["title"], "cargo test");
    assert_eq!(started[0]["status"], "in_progress");
    assert_eq!(started[0]["rawInput"]["command"], "cargo test");
    assert_eq!(started[0]["rawInput"]["cwd"], "/work");
    item["status"] = json!("failed");
    item["aggregatedOutput"] = json!("error[E0308]");
    item["exitCode"] = json!(101);
    let done = items.completed(&item);
    assert_eq!(done.len(), 1);
    assert_eq!(done[0]["sessionUpdate"], "tool_call_update");
    assert_eq!(done[0]["status"], "failed");
    assert_eq!(
        done[0]["rawOutput"],
        json!({ "formatted_output": "error[E0308]" })
    );
}

#[test]
fn reads_lists_and_searches_are_named_for_what_they_touch() {
    let action = |action: Value| {
        command_call(&json!({
            "type": "commandExecution", "id": "c", "command": "x", "cwd": "/w",
            "status": "completed", "commandActions": [action],
        }))
    };
    let read = action(json!({ "type": "read", "command": "cat a", "name": "a", "path": "/w/a" }));
    assert_eq!(read["kind"], "read");
    assert_eq!(read["title"], "Read file '/w/a'");
    assert_eq!(read["locations"], json!([{ "path": "/w/a" }]));
    assert!(read.get("rawInput").is_none());
    let search = action(json!({ "type": "search", "command": "rg x", "query": "x", "path": null }));
    assert_eq!(search["kind"], "search");
    assert_eq!(search["title"], "Search for 'x'");
    let list = action(json!({ "type": "listFiles", "command": "ls", "path": null }));
    assert_eq!(list["title"], "List files");
    assert_eq!(list["kind"], "read");
}

#[test]
fn a_persisted_listing_replays_as_a_call_and_its_output() {
    let item = json!({
        "type": "commandExecution", "id": "exec-f544", "command": "/bin/zsh -lc 'ls -a'",
        "cwd": "/repo", "processId": "45637", "source": "unifiedExecStartup", "status": "completed",
        "commandActions": [{ "type": "listFiles", "command": "ls -a", "path": null }],
        "aggregatedOutput": ".\n..\n.git\n", "exitCode": 0, "durationMs": 0,
    });
    let updates = replayed(&item, &no_files);
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0]["title"], "List files");
    assert_eq!(updates[1]["rawOutput"]["formatted_output"], ".\n..\n.git\n");
    assert!(updates[1].get("_meta").is_none());
}

#[test]
fn tool_server_calls_carry_their_arguments_and_result() {
    let mut items = Items::default();
    let mut item = json!({
        "type": "mcpToolCall", "id": "call_1", "server": "sikemux-tools", "tool": "browser_navigate",
        "status": "inProgress", "arguments": { "url": "https://x" }, "result": null, "error": null,
    });
    let started = items.started(&item);
    assert_eq!(started[0]["title"], "mcp__sikemux-tools__browser_navigate");
    assert_eq!(started[0]["rawInput"]["arguments"]["url"], "https://x");
    assert!(started[0].get("rawOutput").is_none());
    item["status"] = json!("completed");
    item["result"] = json!({ "content": [{ "type": "text", "text": "ok" }] });
    let done = items.completed(&item);
    assert_eq!(done[0]["status"], "completed");
    assert_eq!(done[0]["rawOutput"]["result"]["content"][0]["text"], "ok");
    assert_eq!(done[0]["rawOutput"]["error"], Value::Null);
}

#[test]
fn an_edit_shows_the_file_before_and_after() {
    let item = json!({
        "type": "fileChange", "id": "exec-2", "status": "inProgress",
        "changes": [
            { "path": "/w/a.txt", "kind": { "type": "update", "move_path": null },
              "diff": "@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n" },
            { "path": "/w/new.txt", "kind": { "type": "add" }, "diff": "hello\n" },
            { "path": "/w/old.txt", "kind": { "type": "delete" }, "diff": "bye\n" },
            { "path": "/w/gone.txt", "kind": { "type": "update", "move_path": null },
              "diff": "@@ -1 +1 @@\n-a\n+b\n" },
        ],
    });
    let read = |path: &str| (path == "/w/a.txt").then(|| "one\ntwo\n".to_owned());
    let call = edit_call(&item, "in_progress", &read);
    assert_eq!(call["title"], "Editing files");
    assert_eq!(call["kind"], "edit");
    let blocks = call["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0]["oldText"], "one\ntwo\n");
    assert_eq!(blocks[0]["newText"], "one\nTWO\n");
    assert_eq!(
        blocks[1],
        json!({
            "type": "diff", "path": "/w/new.txt", "oldText": null, "newText": "hello\n",
        })
    );
    assert_eq!(blocks[2]["oldText"], "bye\n");
    assert_eq!(blocks[2]["newText"], "");

    let applied = |path: &str| (path == "/w/a.txt").then(|| "one\nTWO\n".to_owned());
    let replayed = edit_call(&item, "completed", &applied);
    assert_eq!(replayed["content"][0]["oldText"], "one\ntwo\n");
    assert_eq!(replayed["content"][0]["newText"], "one\nTWO\n");
}

#[test]
fn reasoning_is_sent_once_whether_streamed_or_not() {
    let mut items = Items::default();
    let item = json!({ "type": "reasoning", "id": "rs_1", "summary": ["a", "b"], "content": [] });
    let whole = items.completed(&item);
    assert_eq!(whole.len(), 1);
    assert_eq!(whole[0]["content"]["text"], "a\n\nb");
    assert_eq!(whole[0]["sessionUpdate"], "agent_thought_chunk");
    items.thought_delta("rs_2", "a");
    assert!(items
        .completed(&json!({ "type": "reasoning", "id": "rs_2", "summary": ["a"], "content": [] }))
        .is_empty());
}

#[test]
fn a_finished_item_never_started_here_is_shown_whole() {
    let mut items = Items::default();
    let done = items.completed(&json!({
        "type": "mcpToolCall", "id": "call_9", "server": "s", "tool": "t", "status": "failed",
        "arguments": {}, "result": null, "error": { "message": "boom" },
    }));
    assert_eq!(done[0]["sessionUpdate"], "tool_call");
    assert_eq!(done[0]["status"], "failed");
    assert_eq!(done[0]["rawOutput"]["error"]["message"], "boom");
}

#[test]
fn web_searches_are_titled_for_their_action() {
    let search = |action: Value| web_search_title(&json!({ "query": "q", "action": action }));
    assert_eq!(search(Value::Null), "Web search: q");
    assert_eq!(
        search(json!({ "type": "search", "query": null, "queries": ["a", "b"] })),
        "Web search: a, b"
    );
    assert_eq!(
        search(json!({ "type": "open_page", "url": "https://x" })),
        "Open page: https://x"
    );
    assert_eq!(
        search(json!({ "type": "find_in_page", "url": "https://x", "pattern": "p" })),
        "Find in page for 'p' in https://x"
    );
    assert_eq!(search(json!({ "type": "other" })), "Web search");
}

#[test]
fn plans_usage_and_user_inputs_keep_their_shapes() {
    let updated: super::super::notifications::PlanUpdated = serde_json::from_value(json!({
        "explanation": "x",
        "plan": [{ "step": "Read", "status": "completed" }, { "step": "Fix", "status": "inProgress" }],
    }))
    .unwrap();
    let update = plan(&updated.plan);
    assert_eq!(update["entries"][1]["content"], "Fix");
    assert_eq!(update["entries"][1]["status"], "in_progress");
    let used = usage(
        &json!({ "last": { "totalTokens": 900 }, "total": {}, "modelContextWindow": 200000 }),
    )
    .expect("usage");
    assert_eq!(used["used"], 900);
    assert_eq!(used["size"], 200000);
    assert_eq!(
        usage(
            &json!({ "tokenUsage": { "last": { "totalTokens": 9 }, "modelContextWindow": null } })
        ),
        None
    );
    let blocks = user_blocks(&json!({ "content": [
        { "type": "text", "text": "look", "text_elements": [] },
        { "type": "localImage", "path": "/w/shot.png" },
        { "type": "image", "url": "https://x/i.png" },
        { "type": "skill", "name": "deploy", "path": "/s/deploy" },
        { "type": "mention", "name": "app", "path": "app://x" },
    ] }));
    let said: Vec<_> = blocks
        .iter()
        .map(|block| block["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        said,
        [
            "look",
            "[@shot.png](file:///w/shot.png)",
            "[@image](https://x/i.png)",
            "skill:deploy (/s/deploy)"
        ]
    );
}
