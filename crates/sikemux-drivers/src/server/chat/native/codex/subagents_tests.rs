use super::*;
use serde_json::json;

fn send(
    subagents: &mut Subagents,
    method: &str,
    params: Value,
) -> (Route, Vec<Addressed>, Vec<(String, Value)>) {
    let mut out = Vec::new();
    let mut replay = Vec::new();
    let thread = notifications::place(method, &params).thread_id;
    let route = subagents.route(method, thread, &params, &mut out, &mut replay);
    (route, out, replay)
}

fn spawn(sender: &str, child: &str) -> Value {
    json!({ "threadId": sender, "item": {
        "type": "collabAgentToolCall", "id": "c1", "tool": "spawnAgent", "status": "completed",
        "senderThreadId": sender, "receiverThreadIds": [child], "prompt": "Review the diff",
        "agentsStates": { child: { "status": "pendingInit" } },
    } })
}

fn activity(parent: &str, child: &str, kind: &str) -> Value {
    json!({ "threadId": parent, "item": {
        "type": "subAgentActivity", "id": "a1", "kind": kind,
        "agentThreadId": child, "agentPath": "/root/code_reviewer",
    } })
}

#[test]
fn a_spawned_subagent_appears_with_what_it_said_before() {
    let mut subagents = Subagents::new("root".into());
    let (route, out, _) = send(&mut subagents, "item/started", spawn("root", "kid"));
    assert_eq!(route, Route::Taken);
    assert!(out.is_empty());

    let early = json!({ "threadId": "kid", "itemId": "m", "delta": "hi" });
    let (held, _, _) = send(&mut subagents, "item/agentMessage/delta", early.clone());
    assert_eq!(held, Route::Taken);

    let (route, out, replay) = send(
        &mut subagents,
        "item/started",
        activity("root", "kid", "started"),
    );
    assert_eq!(route, Route::Taken);
    assert_eq!(
        out,
        vec![(
            "root".to_owned(),
            states::spawned("kid", "Code reviewer", "Review the diff")
        )]
    );
    assert_eq!(
        replay,
        vec![("item/agentMessage/delta".to_owned(), early.clone())]
    );

    let (route, _, _) = send(&mut subagents, "item/agentMessage/delta", early);
    assert_eq!(route, Route::Session("kid".into()));

    let done = json!({ "threadId": "kid", "turn": { "id": "t", "status": "completed" } });
    let (route, out, _) = send(&mut subagents, "turn/completed", done);
    assert_eq!(route, Route::Taken);
    assert_eq!(
        out,
        vec![("root".to_owned(), Subagent::Completed.update("kid"))]
    );

    let late = json!({ "threadId": "kid", "itemId": "m", "delta": "late" });
    assert_eq!(
        send(&mut subagents, "item/agentMessage/delta", late).0,
        Route::Taken
    );
}

#[test]
fn a_subagent_given_more_work_reopens_its_card() {
    let mut subagents = Subagents::new("root".into());
    send(&mut subagents, "item/started", spawn("root", "kid"));
    send(
        &mut subagents,
        "item/started",
        activity("root", "kid", "started"),
    );
    send(
        &mut subagents,
        "turn/completed",
        json!({ "threadId": "kid", "turn": { "status": "completed" } }),
    );
    let resend = json!({ "threadId": "root", "item": {
        "type": "collabAgentToolCall", "id": "c2", "tool": "sendInput", "status": "inProgress",
        "senderThreadId": "root", "receiverThreadIds": ["kid"], "prompt": "Again",
        "agentsStates": { "kid": { "status": "running" } },
    } });
    let (route, out, _) = send(&mut subagents, "item/started", resend);
    assert_eq!(route, Route::Session("root".into()));
    assert_eq!(
        out,
        vec![("root".to_owned(), Subagent::Running.update("kid"))]
    );
    assert_eq!(subagents.session_of("kid"), "kid");
}

#[test]
fn a_stopped_turn_ends_its_subagents() {
    let mut subagents = Subagents::new("root".into());
    send(&mut subagents, "item/started", spawn("root", "a"));
    send(
        &mut subagents,
        "item/started",
        activity("root", "a", "started"),
    );
    send(&mut subagents, "item/started", spawn("root", "b"));
    let mut out = Vec::new();
    subagents.finish_outstanding(Subagent::Cancelled, &mut out);
    assert_eq!(
        out,
        vec![("root".to_owned(), Subagent::Cancelled.update("a"))]
    );
}

#[test]
fn the_root_and_strangers_go_to_the_root_session() {
    let mut subagents = Subagents::new("root".into());
    let (route, _, _) = send(
        &mut subagents,
        "turn/started",
        json!({ "threadId": "root" }),
    );
    assert_eq!(route, Route::Session("root".into()));
    let (route, _, _) = send(
        &mut subagents,
        "item/agentMessage/delta",
        json!({ "threadId": "other" }),
    );
    assert_eq!(route, Route::Session("root".into()));
    let mut itself = activity("root", "x", "started");
    itself["item"]["agentPath"] = json!("/root");
    let (route, out, _) = send(&mut subagents, "item/started", itself);
    assert_eq!(route, Route::Taken);
    assert!(out.is_empty());
}

#[test]
fn names_come_from_the_path() {
    assert_eq!(
        name_from_path("/root/code_reviewer/", "x".into()),
        "Code reviewer"
    );
    assert_eq!(name_from_path("/root/a-b  c", "x".into()), "A b c");
    assert_eq!(name_from_path("/root/", "x".into()), "Root");
}
