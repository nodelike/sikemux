use reqwest::StatusCode;

sikemux_plugin_api::service!(Cloudflare(CloudflareError, CloudflareResult) {
    id: "cloudflare",
    name: "Cloudflare",
    const SIGNED_OUT: &'static str = "no account is signed in";
    fn said(body: &[u8]) -> Option<String> {
        crate::client::said(body)
    }
    fn refused(status: StatusCode, body: &[u8], spent: Option<u64>) -> CloudflareError {
        crate::client::refused(status, body, spent)
    }
});
