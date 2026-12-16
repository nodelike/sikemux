//! OpenCode 1 names its session events `session.next.*`, calls a tool call's id `callID`, and
//! says nothing when a run starts or ends. These are its events as later versions send them.

use serde_json::{json, Value};

const PREFIX: &str = "session.next.";

/// `event` as later versions send it, with the run's start or end it implies, or `None` when it
/// is not one of OpenCode 1's own.
pub fn translated(event: &Value) -> Option<Vec<Value>> {
    let rest = event["type"].as_str()?.strip_prefix(PREFIX)?;
    let kind = match rest {
        "prompted" => "execution.started",
        "retried" => "retry.scheduled",
        "model.switched" => "model.selected",
        "agent.switched" => "agent.selected",
        rest => rest,
    };
    let mut current = event.clone();
    if let Some(fields) = current.as_object_mut() {
        fields.insert("type".to_owned(), json!(format!("session.{kind}")));
        if let Some(data) = fields.get_mut("data").and_then(Value::as_object_mut) {
            if let Some(id) = data.remove("callID") {
                data.insert("id".to_owned(), id);
            }
            if let Some(metadata) = data.remove("structured") {
                data.insert("metadata".to_owned(), metadata);
            }
        }
    }
    let data = &event["data"];
    let session = &data["sessionID"];
    let ended = match kind {
        "step.ended" if data["finish"] != "tool-calls" => Some(json!({
            "type": "session.execution.succeeded",
            "data": { "sessionID": session },
        })),
        "step.failed" => Some(json!({
            "type": "session.execution.failed",
            "data": { "sessionID": session, "error": data["error"] },
        })),
        _ => None,
    };
    Some(std::iter::once(current).chain(ended).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap_or_default())
            .collect()
    }

    #[test]
    fn later_versions_events_pass_as_they_are() {
        let event = json!({ "type": "session.text.delta", "data": { "sessionID": "ses_a" } });
        assert_eq!(translated(&event), None);
    }

    #[test]
    fn a_prompt_taken_starts_the_run_and_text_keeps_its_fields() {
        let prompted = json!({
            "type": "session.next.prompted",
            "durable": { "seq": 2 },
            "data": { "sessionID": "ses_a" },
        });
        let started = translated(&prompted).unwrap();
        assert_eq!(kinds(&started), ["session.execution.started"]);
        assert_eq!(started[0]["durable"]["seq"], 2);

        let delta = json!({
            "type": "session.next.text.delta",
            "data": { "sessionID": "ses_a", "textID": "text-0", "delta": "alpha" },
        });
        let said = translated(&delta).unwrap();
        assert_eq!(kinds(&said), ["session.text.delta"]);
        assert_eq!(said[0]["data"]["delta"], "alpha");
    }

    #[test]
    fn a_tool_call_goes_by_its_id_and_its_structured_output_is_its_metadata() {
        let success = json!({
            "type": "session.next.tool.success",
            "data": {
                "sessionID": "ses_a", "callID": "call_1",
                "structured": { "name": "a.txt" }, "content": [],
            },
        });
        let done = translated(&success).unwrap();
        assert_eq!(kinds(&done), ["session.tool.success"]);
        assert_eq!(done[0]["data"]["id"], "call_1");
        assert_eq!(done[0]["data"]["metadata"]["name"], "a.txt");
        assert!(done[0]["data"].get("callID").is_none());
    }

    #[test]
    fn a_step_ending_on_tool_calls_keeps_the_run_going() {
        let step = json!({
            "type": "session.next.step.ended",
            "data": { "sessionID": "ses_a", "finish": "tool-calls" },
        });
        assert_eq!(kinds(&translated(&step).unwrap()), ["session.step.ended"]);
    }

    #[test]
    fn a_last_step_ends_the_run() {
        let step = json!({
            "type": "session.next.step.ended",
            "durable": { "seq": 6 },
            "data": { "sessionID": "ses_a", "finish": "stop" },
        });
        let ended = translated(&step).unwrap();
        assert_eq!(
            kinds(&ended),
            ["session.step.ended", "session.execution.succeeded"]
        );
        assert_eq!(ended[1]["data"]["sessionID"], "ses_a");
        assert!(ended[1].get("durable").is_none());
    }

    #[test]
    fn a_failed_step_fails_the_run_with_its_error() {
        let error = json!({ "type": "unknown", "message": "Model unavailable" });
        let step = json!({
            "type": "session.next.step.failed",
            "data": { "sessionID": "ses_a", "error": error },
        });
        let failed = translated(&step).unwrap();
        assert_eq!(
            kinds(&failed),
            ["session.step.failed", "session.execution.failed"]
        );
        assert_eq!(failed[1]["data"]["error"], error);
    }
}
