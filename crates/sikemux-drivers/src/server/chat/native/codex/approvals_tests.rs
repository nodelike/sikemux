use super::*;

fn ids(question: &Question) -> Vec<String> {
    question.request["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["optionId"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_command_offers_its_choices_in_order() {
    let params = json!({
        "threadId": "t", "turnId": "u", "itemId": "exec-1", "reason": "needs network",
        "command": "/bin/zsh -lc 'git push'", "cwd": "/w",
        "commandActions": [{ "type": "unknown", "command": "git push" }],
        "networkApprovalContext": null, "additionalPermissions": null,
        "proposedExecpolicyAmendment": ["git", "push"], "proposedNetworkPolicyAmendments": null,
        "availableDecisions": null,
    });
    let question = command("t", &params).unwrap();
    assert_eq!(
        ids(&question),
        [
            "allow_once",
            "allow_for_session",
            "accept_execpolicy_amendment",
            "decline",
            "cancel"
        ]
    );
    let request = &question.request;
    assert_eq!(request["sessionId"], "t");
    assert_eq!(request["toolCall"]["toolCallId"], "exec-1");
    assert_eq!(
        request["toolCall"]["rawInput"],
        json!({ "command": "git push", "cwd": "/w" })
    );
    assert!(request["options"][2]["name"]
        .as_str()
        .is_some_and(|name| name.contains("git push")));
    assert_eq!(
        question.answer(Some("allow_once")),
        json!({ "decision": "accept" })
    );
    assert_eq!(
        question.answer(Some("decline")),
        json!({ "decision": "decline" })
    );
    assert_eq!(
        question.answer(Some("accept_execpolicy_amendment")),
        json!({ "decision": { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["git", "push"] } } })
    );
    assert_eq!(question.answer(None), json!({ "decision": "cancel" }));
    assert_eq!(
        question.answer(Some("unknown")),
        json!({ "decision": "cancel" })
    );
}

#[test]
fn a_network_request_names_the_host() {
    let params = json!({
        "itemId": "exec-2", "command": "curl x", "cwd": "/w", "commandActions": [],
        "networkApprovalContext": { "host": "example.com", "protocol": "https" },
        "proposedNetworkPolicyAmendments": [{ "host": "example.com", "action": "deny" }],
    });
    let question = command("t", &params).unwrap();
    assert_eq!(
        ids(&question),
        [
            "allow_once",
            "allow_for_session",
            "apply_network_policy_amendment:0",
            "decline",
            "cancel"
        ]
    );
    assert!(question.request["toolCall"]["title"]
        .as_str()
        .is_some_and(|title| title.contains("example.com")));
    assert_eq!(
        question.request["toolCall"]["rawInput"]["url"],
        "https://example.com"
    );
    assert_eq!(
        question.answer(Some("apply_network_policy_amendment:0")),
        json!({ "decision": { "applyNetworkPolicyAmendment": {
            "network_policy_amendment": { "host": "example.com", "action": "deny" },
        } } })
    );
}

#[test]
fn decisions_codex_names_are_kept_and_unshowable_ones_cancel() {
    let mut params =
        json!({ "itemId": "e", "command": "ls", "availableDecisions": ["accept", "cancel"] });
    assert_eq!(
        ids(&command("t", &params).unwrap()),
        ["allow_once", "cancel"]
    );
    params["availableDecisions"] = json!(["accept"]);
    assert!(command("t", &params).is_none());
    params["availableDecisions"] = json!(["accept", "cancel", "bogus"]);
    assert!(command("t", &params).is_none());
}

#[test]
fn an_edit_lists_its_files_and_has_no_decline() {
    let item = json!({ "changes": [{ "path": "/w/a" }, { "path": "/w/b" }, { "path": "/w/a" }] });
    let question = file_change("t", &json!({ "itemId": "exec-3" }), Some(&item));
    assert_eq!(
        ids(&question),
        ["allow_once", "allow_for_session", "cancel"]
    );
    assert_eq!(
        question.request["toolCall"]["locations"],
        json!([{ "path": "/w/a" }, { "path": "/w/b" }])
    );
    assert_eq!(
        question.answer(Some("allow_for_session")),
        json!({ "decision": "acceptForSession" })
    );
}

#[test]
fn permissions_are_granted_for_a_scope_or_refused() {
    let params = json!({
        "itemId": "p", "cwd": "/w", "environmentId": null,
        "permissions": { "network": { "enabled": true }, "fileSystem": null },
    });
    let question = permissions("t", &params);
    assert_eq!(
        question.answer(Some("allow_permissions_session")),
        json!({ "permissions": { "network": { "enabled": true } }, "scope": "session", "strictAutoReview": false })
    );
    assert_eq!(question.answer(None), refused_permissions());
    assert_eq!(
        question.request["toolCall"]["content"][0]["content"]["text"],
        "Enable network access"
    );
}

#[test]
fn a_tool_approval_lands_on_its_call_and_forms_are_cancelled() {
    let params = json!({
        "threadId": "t", "serverName": "s", "mode": "form", "message": "Run tool?",
        "requestedSchema": { "type": "object", "properties": {} },
        "_meta": { "codex_approval_kind": "mcp_tool_call", "persist": ["session"] },
    });
    #[expect(
        clippy::unreachable,
        reason = "a correlated call never makes its own id"
    )]
    let question = elicitation("t", &params, Some("call_1".into()), || unreachable!()).unwrap();
    assert_eq!(ids(&question), ["allow_once", "allow_session", "cancel"]);
    assert_eq!(question.request["toolCall"]["toolCallId"], "call_1");
    assert_eq!(question.resumes.as_deref(), Some("call_1"));
    assert_eq!(
        question.answer(Some("allow_session")),
        json!({ "action": "accept", "content": null, "_meta": { "persist": "session" } })
    );
    assert!(question.allows(Some("allow_once")));
    assert_eq!(question.answer(None), cancelled_elicitation());

    let form = json!({
        "mode": "form", "message": "Name?",
        "requestedSchema": { "type": "object", "properties": { "name": { "type": "string" } } },
    });
    assert!(elicitation("t", &form, None, String::new).is_none());
}
