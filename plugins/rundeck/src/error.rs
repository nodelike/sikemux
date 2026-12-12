use sikemux_plugin_api::Unreachable;

sikemux_plugin_api::service!(Rundeck(RundeckError, RundeckResult) {
    id: "rundeck",
    name: "Rundeck",
    fn unreachable(kind: Unreachable, host: Option<&str>) -> String {
        let how = match kind {
            Unreachable::Timeout => "it did not answer in time",
            Unreachable::Offline => "the connection failed",
        };
        format!(
            "Can't reach Rundeck at {} ({how}). Check the network or VPN.",
            host.unwrap_or("its address")
        )
    }
});
