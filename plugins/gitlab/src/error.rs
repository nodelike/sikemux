sikemux_plugin_api::service!(Gitlab(GitlabError, GitlabResult) {
    id: "gitlab",
    name: "GitLab",
    fn said(body: &[u8]) -> Option<String> {
        crate::client::error_message(body)
    }
});
