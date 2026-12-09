//! What a phone build still in the stores reads differently from this core's JSON, put right on its
//! connection alone.
//! phone-compat: 0.2.0 dotSize paneDotSize customThemes paneShader cloudBrowser cloudBrowserShortcut windowView running next assertions blockers kind secret

use std::borrow::Cow;

use serde_json::Value;
use sikemux_wire::protocol::{encode_frame, FrameKind};

/// Which compatibility shims a peer's agreed protocol version needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compat {
    None,
    /// Protocol 16-17 builds built before `PersonCall.kind` and `AgentQuestion.secret` were removed.
    AskKindAndSecret,
    /// Protocol <16 store builds (0.2.0) that also expect whole-number dot sizes and retired fields.
    Pre16,
}

pub fn compat(version: u32) -> Compat {
    if version < 16 {
        Compat::Pre16
    } else if version < 18 {
        Compat::AskKindAndSecret
    } else {
        Compat::None
    }
}

pub fn fit(compat: Compat, frame: &[u8]) -> Cow<'_, [u8]> {
    if compat == Compat::None {
        return Cow::Borrowed(frame);
    }
    let Some((&kind, payload)) = frame.get(4..).and_then(<[u8]>::split_first) else {
        return Cow::Borrowed(frame);
    };
    if kind != FrameKind::Control as u8 || !mentions_any(compat, payload) {
        return Cow::Borrowed(frame);
    }
    let Ok(mut message) = serde_json::from_slice::<Value>(payload) else {
        return Cow::Borrowed(frame);
    };
    put_right(compat, &mut message);
    match serde_json::to_vec(&message) {
        Ok(payload) => Cow::Owned(encode_frame(FrameKind::Control, &[&payload])),
        Err(_) => Cow::Borrowed(frame),
    }
}

fn mentions_any(compat: Compat, payload: &[u8]) -> bool {
    let keys: &[&[u8]] = match compat {
        Compat::None => return false,
        Compat::AskKindAndSecret => &[b"\"raisedAt\"", b"\"asked\""],
        Compat::Pre16 => &[
            b"otSize\"",
            b"\"cards\"",
            b"\"downloadedBytes\"",
            b"\"raisedAt\"",
            b"\"asked\"",
        ],
    };
    keys.iter()
        .any(|key| payload.windows(key.len()).any(|window| window == *key))
}

fn put_right(compat: Compat, value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| put_right(compat, item)),
        Value::Object(object) => {
            if compat == Compat::Pre16 {
                for key in ["dotSize", "paneDotSize"] {
                    if let Some(size) = object.get(key).and_then(Value::as_f64) {
                        object.insert(key.into(), Value::from(size.round() as i64));
                    }
                }
                if object.contains_key("paneDotSize") {
                    object
                        .entry("customThemes")
                        .or_insert(Value::Array(Vec::new()));
                    object.entry("paneShader").or_insert(Value::Bool(false));
                    object
                        .entry("windowView")
                        .or_insert(Value::from("workbench"));
                    for key in ["cloudBrowser", "cloudBrowserShortcut"] {
                        object.entry(key).or_insert(Value::from(""));
                    }
                }
                if object.contains_key("cards") && object.contains_key("settings") {
                    object.entry("running").or_insert(Value::from(0));
                }
                if object.contains_key("downloadedBytes") {
                    object.entry("blockers").or_insert(Value::Array(Vec::new()));
                }
                if object.contains_key("acceptance") && object.contains_key("column") {
                    object.entry("next").or_insert(Value::Array(Vec::new()));
                    object
                        .entry("assertions")
                        .or_insert(Value::Array(Vec::new()));
                }
            }
            if object.contains_key("raisedAt") && object.contains_key("asker") {
                object.entry("kind").or_insert(Value::from("taste"));
            }
            if object.contains_key("asked") && object.contains_key("blocked") {
                object.entry("secret").or_insert(Value::Bool(false));
            }
            object
                .values_mut()
                .for_each(|entry| put_right(compat, entry));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sikemux_wire::protocol::{encode_control, read_frame_sync};

    fn decode_payload(frame: &[u8]) -> Value {
        let mut slice = frame;
        let parsed = read_frame_sync(&mut slice).unwrap().unwrap();
        serde_json::from_slice(&parsed.payload).unwrap()
    }

    #[test]
    fn protocol_17_gets_ask_kind_and_secret_without_pre16_rewrites() {
        let frame = encode_control(&json!({
            "type": "event",
            "event": {
                "kind": "view",
                "view": {
                    "calls": [{
                        "id": "call-1",
                        "raisedAt": 1234,
                        "asker": { "agentId": "a1", "name": "Chief", "cli": "claude" }
                    }],
                    "workspace": { "backdrop": { "look": { "dotSize": 1.25 } } }
                }
            }
        }))
        .unwrap();

        let fitted = fit(compat(17), &frame);
        let decoded = decode_payload(&fitted);
        assert_eq!(decoded["event"]["view"]["calls"][0]["kind"], "taste");
        assert_eq!(
            decoded["event"]["view"]["workspace"]["backdrop"]["look"]["dotSize"],
            1.25
        );
    }

    #[test]
    fn protocol_18_passes_through_without_reencoding() {
        let frame = encode_control(&json!({
            "calls": [{ "id": "call-1", "raisedAt": 1234, "asker": { "agentId": "a1" } }]
        }))
        .unwrap();
        let fitted = fit(compat(18), &frame);
        assert!(matches!(fitted, Cow::Borrowed(_)));
    }

    #[test]
    fn protocol_17_chat_frames_pass_through_borrowed() {
        let frame = encode_control(&json!({
            "type": "event",
            "event": { "kind": "chat", "agentId": "a1", "seq": 1, "changes": [] }
        }))
        .unwrap();
        let fitted = fit(compat(17), &frame);
        assert!(matches!(fitted, Cow::Borrowed(_)));
    }
}
