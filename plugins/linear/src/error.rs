use sikemux_plugin_api::http;

sikemux_plugin_api::service!(Linear(LinearError, LinearResult) {
    id: "linear",
    name: "Linear",
    const SIGNED_OUT: &'static str = "no workspace is signed in";
    fn said(body: &[u8]) -> Option<String> {
        http::quoted(body)
    }
});
