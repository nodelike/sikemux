use reqwest::StatusCode;

sikemux_plugin_api::service!(Vercel(VercelError, VercelResult) {
    id: "vercel",
    name: "Vercel",
    fn refused(status: StatusCode, body: &[u8], spent: Option<u64>) -> VercelError {
        crate::client::refused(status, body, spent)
    }
});
