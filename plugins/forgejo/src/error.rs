sikemux_plugin_api::service!(Forgejo(ForgejoError, ForgejoResult) {
    id: "forgejo",
    name: "Forgejo",
    fn said(body: &[u8]) -> Option<String> {
        crate::client::error_message(body)
    }
});
