sikemux_plugin_api::service!(Github(GithubError, GithubResult) {
    id: "github",
    name: "GitHub",
    fn said(body: &[u8]) -> Option<String> {
        crate::client::error_message(body)
    }
});
