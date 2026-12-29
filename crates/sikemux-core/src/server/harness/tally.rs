//! How often each agent tool was called, and how often it worked.

use serde::{Deserialize, Serialize};

use super::*;

/// A plugin tool is named by the agent's tool name, anything else by its
/// method. Listing plugin tools is not a call.
pub(super) fn tool_name(request: &HarnessRequest) -> Option<String> {
    match request.method.as_str() {
        method if !methods::of(method).counted => None,
        "plugins.call" => request
            .params
            .get("tool")
            .or_else(|| request.params.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        method => Some(method.to_owned()),
    }
}

#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
pub(super) struct Tally {
    pub(super) calls: u64,
    pub(super) failures: u64,
}

/// How often agents call each tool and how often a call fails, so the tool
/// surface can be trimmed by what is used. The tally stays on this machine.
pub(super) fn record_tool_call(path: &Path, tool: &str, succeeded: bool) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _held = ONE_AT_A_TIME.locked();
    if let Err(error) = add_tool_call(path, tool, succeeded) {
        eprintln!("sikemux core: could not count a call to {tool}: {error}");
    }
}

pub(super) fn add_tool_call(path: &Path, tool: &str, succeeded: bool) -> std::io::Result<()> {
    let mut tallies: BTreeMap<String, Tally> =
        sikemux_process::files::read_or_set_aside(path, sikemux_base::json::from_slice)
            .unwrap_or_default();
    let tally = tallies.entry(tool.to_owned()).or_default();
    tally.calls += 1;
    if !succeeded {
        tally.failures += 1;
    }
    sikemux_process::files::write_atomic_unsynced(
        path,
        &sikemux_base::json::to_vec_pretty(&tallies)?,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plugin_tally_reads_tool_or_name_field() {
        let with_tool = HarnessRequest {
            id: "1".into(),
            project: "/tmp".into(),
            agent_id: None,
            method: "plugins.call".into(),
            params: json!({ "tool": "posthog_query" }),
        };
        let with_name = HarnessRequest {
            id: "2".into(),
            project: "/tmp".into(),
            agent_id: None,
            method: "plugins.call".into(),
            params: json!({ "name": "notion_search" }),
        };
        assert_eq!(tool_name(&with_tool).as_deref(), Some("posthog_query"));
        assert_eq!(tool_name(&with_name).as_deref(), Some("notion_search"));
    }
}
