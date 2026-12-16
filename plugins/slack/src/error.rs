use sikemux_plugin_api::http;

sikemux_plugin_api::service!(Slack(SlackError, SlackResult) {
    id: "slack",
    name: "Slack",
    const SIGNED_OUT: &'static str = "no workspace is signed in";
    fn said(body: &[u8]) -> Option<String> {
        http::quoted(body)
    }
});

pub fn missing_scope(scope: &str) -> SlackError {
    SlackError::Forbidden(format!(
        "the token cannot do this; add the {scope} scope to the Slack app and sign in again"
    ))
}

pub fn in_words(code: &str) -> String {
    match code {
        "channel_not_found" => "that channel does not exist, or this account cannot see it".into(),
        "not_in_channel" => "this account is not in that channel".into(),
        "thread_not_found" | "message_not_found" => {
            "that message is gone, or this account cannot see it".into()
        }
        "is_archived" => "that channel is archived".into(),
        "msg_too_long" => "the message is too long for Slack".into(),
        "no_text" => "the message is empty".into(),
        "user_not_found" | "users_not_found" => "no such person in this workspace".into(),
        other => other.replace('_', " "),
    }
}
