use sikemux_plugin_api::http;

sikemux_plugin_api::service!(Jira(JiraError, JiraResult) {
    id: "jira",
    name: "Jira",
    const SIGNED_OUT: &'static str = "no site is signed in";
    fn said(body: &[u8]) -> Option<String> {
        http::said_json(body, crate::client::error_message)
    }
});
