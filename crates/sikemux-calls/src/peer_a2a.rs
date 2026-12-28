//! Additive RPC parameter types for same-org bounded A2A thread and trust controls.

use serde::{Deserialize, Serialize};
use sikemux_view::peer_a2a::{A2AThreadAction, A2ATrustPosture};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default)]
    pub include_closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadControlParams {
    pub thread_id: String,
    pub action: A2AThreadAction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2ATrustListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTeammateA2ATrustParams {
    pub org_id: String,
    pub member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub posture: A2ATrustPosture,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadFeedParams {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadReplyParams {
    pub thread_id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadStopParams {
    pub thread_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::{A2AThreadFeed, A2AThreadReply, A2AThreadStop};
    use crate::Call;
    use serde_json::json;

    #[test]
    fn a2a_thread_feed_reply_stop_rpc_round_trip() {
        assert_eq!(A2AThreadFeed::METHOD, "a2aThreadFeed");
        assert_eq!(A2AThreadReply::METHOD, "a2aThreadReply");
        assert_eq!(A2AThreadStop::METHOD, "a2aThreadStop");

        let feed: <A2AThreadFeed as Call>::Params = serde_json::from_value(json!({
            "threadId": "thread-42",
            "before": 99,
            "turns": 5
        }))
        .expect("parse A2AThreadFeedParams");
        assert_eq!(
            feed,
            A2AThreadFeedParams {
                thread_id: "thread-42".into(),
                before: Some(99),
                turns: Some(5),
            }
        );

        let reply: <A2AThreadReply as Call>::Params = serde_json::from_value(json!({
            "threadId": "thread-42",
            "text": "Sounds good"
        }))
        .expect("parse A2AThreadReplyParams");
        assert_eq!(
            reply,
            A2AThreadReplyParams {
                thread_id: "thread-42".into(),
                text: "Sounds good".into(),
            }
        );

        let stop: <A2AThreadStop as Call>::Params = serde_json::from_value(json!({
            "threadId": "thread-42"
        }))
        .expect("parse A2AThreadStopParams");
        assert_eq!(
            stop,
            A2AThreadStopParams {
                thread_id: "thread-42".into(),
            }
        );
    }
}
