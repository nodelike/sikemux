sikemux_plugin_api::service!(Bitbucket(BitbucketError, BitbucketResult) {
    id: "bitbucket",
    name: "Bitbucket",
    fn said(body: &[u8]) -> Option<String> {
        crate::client::error_message(body)
    }
});
