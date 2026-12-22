//! Reading a permission request the way every short answer to it does: the
//! notch, notifications and approving on the person's behalf.

use serde::Deserialize;
use serde_json::{json, Value};
use sikemux_view::chat::PermissionKind;

use sikemux_wire::protocol::PermissionChoices;

/// A permission request as the chat reads it: the session, the tool call and
/// what can be answered.
pub fn request(session: &str, tool_call: Value, options: &[Value]) -> Value {
    json!({ "sessionId": session, "toolCall": tool_call, "options": options })
}

pub fn option(id: &str, name: &str, kind: PermissionKind) -> Value {
    json!({ "optionId": id, "name": name, "kind": kind })
}

/// Marks an allow that lasts only for the session, so a client offering one
/// "Always allow" picks a lasting allow when there is one.
pub fn for_session(mut option: Value) -> Value {
    if let Some(meta) = option
        .as_object_mut()
        .map(|object| object.entry("_meta").or_insert_with(|| json!({})))
        .and_then(Value::as_object_mut)
    {
        meta.insert("scope".to_owned(), json!("session"));
    }
    option
}

pub fn kind_of(option: &Value) -> PermissionKind {
    PermissionKind::deserialize(option.get("kind").unwrap_or(&Value::Null))
        .unwrap_or(PermissionKind::Unknown)
}

/// Where an option stands among a request's: allowing once first, then always, then the rest.
pub fn allow_first(option: &Value) -> u8 {
    match kind_of(option) {
        PermissionKind::AllowOnce => 0,
        PermissionKind::AllowAlways => 1,
        _ => 2,
    }
}

struct Offered<'a> {
    id: &'a str,
    kind: PermissionKind,
    session_only: bool,
}

fn offered(request: &Value) -> Vec<Offered<'_>> {
    request
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| {
            Some(Offered {
                id: option.get("optionId")?.as_str()?,
                kind: PermissionKind::deserialize(option.get("kind")?).ok()?,
                session_only: option.pointer("/_meta/scope").and_then(Value::as_str)
                    == Some("session"),
            })
        })
        .collect()
}

fn first<'a>(options: &[Offered<'a>], kind: PermissionKind) -> Option<&'a str> {
    options
        .iter()
        .find(|option| option.kind == kind)
        .map(|option| option.id)
}

pub fn choices(request: &Value) -> PermissionChoices {
    let options = offered(request);
    let lasting = options
        .iter()
        .find(|option| option.kind == PermissionKind::AllowAlways && !option.session_only)
        .map(|option| option.id);
    let raw = request.pointer("/toolCall/rawInput");
    let command = ["command", "cmd"]
        .into_iter()
        .find_map(|key| raw?.get(key)?.as_str())
        .map(str::to_owned);
    PermissionChoices {
        allow_once: first(&options, PermissionKind::AllowOnce).map(str::to_owned),
        allow_always: lasting
            .or_else(|| first(&options, PermissionKind::AllowAlways))
            .map(str::to_owned),
        reject: first(&options, PermissionKind::RejectOnce)
            .or_else(|| first(&options, PermissionKind::RejectAlways))
            .map(str::to_owned),
        command,
        title: request
            .pointer("/toolCall/title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .map(str::to_owned),
    }
}

/// The answer that lets one tool call through without granting more.
pub fn approval(request: &Value) -> Option<String> {
    let options = offered(request);
    first(&options, PermissionKind::AllowOnce)
        .or_else(|| first(&options, PermissionKind::AllowAlways))
        .map(str::to_owned)
}

/// The answer that rejects one tool call without closing the session.
pub fn rejection(request: &Value) -> Option<String> {
    let options = offered(request);
    first(&options, PermissionKind::RejectOnce)
        .or_else(|| first(&options, PermissionKind::RejectAlways))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn approval_lets_one_call_through() {
        let request = |options: Value| json!({ "options": options });
        let always = json!({ "optionId": "always", "kind": "allow_always" });
        let once = json!({ "optionId": "once", "kind": "allow_once" });
        let reject = json!({ "optionId": "reject", "kind": "reject_once" });
        assert_eq!(
            approval(&request(json!([always, once, reject]))).as_deref(),
            Some("once")
        );
        assert_eq!(
            approval(&request(json!([always]))).as_deref(),
            Some("always")
        );
        assert_eq!(approval(&request(json!([reject]))), None);
    }

    #[test]
    fn rejection_prefers_reject_once_over_reject_always() {
        let request = |options: Value| json!({ "options": options });
        let once = json!({ "optionId": "reject_once", "kind": "reject_once" });
        let always = json!({ "optionId": "reject_always", "kind": "reject_always" });
        let allow = json!({ "optionId": "allow_once", "kind": "allow_once" });
        assert_eq!(
            rejection(&request(json!([always, once, allow]))).as_deref(),
            Some("reject_once")
        );
        assert_eq!(
            rejection(&request(json!([always, allow]))).as_deref(),
            Some("reject_always")
        );
        assert_eq!(rejection(&request(json!([allow]))), None);
    }

    #[test]
    fn always_allow_is_the_allow_that_outlasts_the_session() {
        let request = json!({
            "toolCall": { "title": "Run command", "rawInput": { "command": "pnpm test" } },
            "options": [
                { "optionId": "allow_once", "kind": "allow_once" },
                { "optionId": "allow_for_session", "kind": "allow_always", "_meta": { "scope": "session" } },
                { "optionId": "accept_execpolicy_amendment", "kind": "allow_always" },
                { "optionId": "block", "kind": "reject_always" },
            ],
        });
        let choices = choices(&request);
        assert_eq!(
            choices.allow_always.as_deref(),
            Some("accept_execpolicy_amendment")
        );
        assert_eq!(choices.reject.as_deref(), Some("block"));
        assert_eq!(choices.command.as_deref(), Some("pnpm test"));
    }
}
