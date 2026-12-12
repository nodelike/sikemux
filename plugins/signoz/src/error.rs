use sikemux_plugin_api::http;

sikemux_plugin_api::service!(Signoz(SignozError, SignozResult) {
    id: "signoz",
    name: "SigNoz",
    const SIGNED_OUT: &'static str = "not configured";
    fn said(body: &[u8]) -> Option<String> {
        http::said_json(body, crate::client::error_message)
    }
});
