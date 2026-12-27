use super::*;
use serde_json::json;
use sikemux_plugin_api::{Manifested, PluginFuture};

#[test]
fn every_built_in_manifest_parses() {
    for plugin in builtin::plugins() {
        Manifest::from_json(plugin.manifest()).expect("its manifest parses");
    }
}

#[test]
fn every_vault_book_plugin_id_matches_accounts_schema() {
    let data = tempfile::tempdir().expect("tempdir");
    let host = PluginHost::with_builtins(data.path()).expect("plugin runtime starts");
    let books = host.vault_books();
    assert!(
        books
            .iter()
            .any(|(id, _, _)| id == crate::remote_mcp::MANAGEMENT_PLUGIN_ID),
        "remote MCP vault book must be registered"
    );
    for (id, _, _) in &books {
        // Matches server/protocol/schema/vault.json#/$defs/PluginId
        // and server/api/migrations/0016_vault.sql: ^sikemux\.[a-z0-9-]{1,48}$
        let suffix = id
            .strip_prefix("sikemux.")
            .unwrap_or_else(|| panic!("vault book plugin id `{id}` must start with `sikemux.`"));
        assert!(
            (1..=48).contains(&suffix.len())
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "vault book plugin id `{id}` violates ^sikemux\\.[a-z0-9-]{{1,48}}$"
        );
    }
}

struct Echo(String);

static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Echo {
    fn plugin(id: &str) -> Arc<dyn Plugin> {
        let manifest = json!({ "id": id, "name": "Echo" }).to_string();
        Arc::new(Self(manifest))
    }
}

impl Manifested for Echo {
    fn manifest(&self) -> &str {
        &self.0
    }
}

impl Plugin for Echo {
    fn call<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        method: &'a str,
        params: Value,
    ) -> PluginFuture<'a, Value> {
        Box::pin(async move {
            match method {
                "echo" => Ok(params),
                "block" => {
                    std::thread::sleep(Duration::from_millis(300));
                    Ok(Value::Null)
                }
                "block_until_told" => {
                    let give_up = std::time::Instant::now() + Duration::from_secs(30);
                    while !TOLD.load(std::sync::atomic::Ordering::SeqCst)
                        && std::time::Instant::now() < give_up
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Ok(Value::Null)
                }
                "hang" => std::future::pending().await,
                "fail" => Err(
                    PluginError::new(FailureCategory::Unconfigured, "sign in first")
                        .with_status(401),
                ),
                _ => Err(PluginError::unknown_method(method)),
            }
        })
    }
}

fn host(plugins: Vec<Arc<dyn Plugin>>) -> PluginHost {
    PluginHost::new(
        Path::new("/tmp/plugins"),
        plugins,
        Duration::from_millis(100),
    )
    .expect("plugin runtime starts")
}

#[test]
#[cfg(all(feature = "github", feature = "signoz"))]
fn collects_the_shell_variables_plugins_read() {
    let data = tempfile::tempdir().expect("tempdir");
    let host = PluginHost::with_builtins(data.path()).expect("plugin runtime starts");
    let names = host.shell_variables();
    for name in [
        "GH_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GH_HOST",
        "SIGNOZ_API_KEY",
    ] {
        assert!(names.iter().any(|found| found == name), "{name} is missing");
    }
}

#[test]
fn skips_a_plugin_registered_twice() {
    let host = host(vec![Echo::plugin("test.echo"), Echo::plugin("test.echo")]);
    let ids: Vec<String> = host.manifests().map(|m| m.id.clone()).collect();
    assert_eq!(ids, ["test.echo"]);
}

#[tokio::test]
async fn routes_calls_and_tags_errors_with_the_plugin() {
    let host = host(vec![Echo::plugin("test.echo")]);
    assert_eq!(
        host.call("test.echo", "echo", json!({ "a": 1 })).await.ok(),
        Some(json!({ "a": 1 }))
    );

    let error = host
        .call("test.echo", "fail", Value::Null)
        .await
        .expect_err("fails");
    let wire = serde_json::to_value(&error).expect("serializes");
    assert_eq!(
        wire,
        json!({ "category": "unconfigured", "message": "sign in first", "status": 401, "plugin": "test.echo" })
    );

    let missing = host
        .call("test.nope", "echo", Value::Null)
        .await
        .expect_err("fails");
    assert_eq!(
        serde_json::to_value(&missing).expect("serializes")["category"],
        "not-installed"
    );
}

#[tokio::test]
async fn agents_reach_only_the_methods_a_plugin_names_as_tools() {
    let manifest = json!({
        "id": "test.echo", "name": "Echo",
        "tools": [{ "name": "echo_back", "method": "echo", "description": "Echo." }],
    })
    .to_string();
    let host = host(vec![Arc::new(Echo(manifest))]);

    let offered: Vec<(&str, &str)> = host
        .agent_tools()
        .into_iter()
        .map(|(plugin, tool)| (plugin, tool.name.as_str()))
        .collect();
    assert_eq!(offered, [("test.echo", "echo_back")]);
    assert_eq!(
        host.call_agent_tool("echo_back", json!({ "a": 1 }))
            .await
            .ok(),
        Some(json!({ "a": 1 }))
    );
    assert!(host.call_agent_tool("fail", Value::Null).await.is_err());
}

#[tokio::test]
async fn a_switched_off_plugin_answers_nothing_and_offers_no_tools() {
    let manifest = json!({
        "id": "test.echo", "name": "Echo",
        "tools": [{ "name": "echo_back", "method": "echo", "description": "Echo." }],
    })
    .to_string();
    let host = host(vec![Arc::new(Echo(manifest))]);

    host.set_disabled(vec!["test.echo".into()]);
    let refused = host
        .call("test.echo", "echo", Value::Null)
        .await
        .expect_err("switched off");
    assert_eq!(
        serde_json::to_value(&refused).expect("serializes")["category"],
        "disabled"
    );
    assert!(host.agent_tools().is_empty());

    host.set_disabled(Vec::new());
    assert!(host.call("test.echo", "echo", Value::Null).await.is_ok());
    assert_eq!(host.agent_tools().len(), 1);
}

/// Offers its tools only to agents whose repository has a remote on `host`.
struct Picky {
    manifest: String,
    host: &'static str,
}

impl Picky {
    fn plugin(id: &str, host: &'static str) -> Arc<dyn Plugin> {
        let manifest = json!({
            "id": id, "name": "Picky",
            "tools": [{ "name": "picky_look", "method": "look", "description": "Look." }],
        })
        .to_string();
        Arc::new(Self { manifest, host })
    }
}

impl Manifested for Picky {
    fn manifest(&self) -> &str {
        &self.manifest
    }
}

impl Plugin for Picky {
    fn call<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        method: &'a str,
        _params: Value,
    ) -> PluginFuture<'a, Value> {
        Box::pin(async move { Err(PluginError::unknown_method(method)) })
    }

    fn offers_agent_tools<'a>(
        &'a self,
        _ctx: &'a PluginContext,
        remotes: &'a [String],
    ) -> PluginFuture<'a, bool> {
        Box::pin(async move { Ok(remotes.iter().any(|remote| remote.contains(self.host))) })
    }
}

fn offered_to(host: &PluginHost, remotes: &[&str]) -> Vec<String> {
    let remotes: Vec<String> = remotes.iter().map(|remote| (*remote).to_owned()).collect();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(host.agent_tools_for(&remotes))
        .into_iter()
        .map(|(plugin, _)| plugin.to_owned())
        .collect()
}

#[test]
fn an_agent_is_offered_only_the_tools_that_would_work_in_its_repository() {
    let host = host(vec![
        Picky::plugin("test.github", "github.com"),
        Picky::plugin("test.bitbucket", "bitbucket.org"),
    ]);
    assert_eq!(
        offered_to(&host, &["git@bitbucket.org:team/app.git"]),
        ["test.bitbucket"]
    );
    assert!(offered_to(&host, &[]).is_empty());

    host.set_disabled(vec!["test.bitbucket".into()]);
    assert!(offered_to(&host, &["git@bitbucket.org:team/app.git"]).is_empty());
}

#[test]
fn a_tool_name_passes_to_the_next_plugin_when_the_first_is_not_offered() {
    let host = host(vec![
        Picky::plugin("test.a", "github.com"),
        Picky::plugin("test.b", "bitbucket.org"),
    ]);
    assert_eq!(
        offered_to(&host, &["https://bitbucket.org/team/app"]),
        ["test.b"]
    );
    assert_eq!(host.agent_tools().len(), 1);
}

#[test]
fn the_first_plugin_keeps_a_tool_name_two_plugins_claim() {
    let claiming = |id: &str| -> Arc<dyn Plugin> {
        let manifest = json!({
            "id": id, "name": "Echo",
            "tools": [{ "name": "echo_back", "method": "echo", "description": "Echo." }],
        })
        .to_string();
        Arc::new(Echo(manifest))
    };
    let host = host(vec![claiming("test.b"), claiming("test.a")]);
    let offered: Vec<&str> = host
        .agent_tools()
        .into_iter()
        .map(|(plugin, _)| plugin)
        .collect();
    assert_eq!(offered, ["test.a"]);
}

#[tokio::test]
async fn a_plugin_that_never_answers_times_out() {
    let host = host(vec![Echo::plugin("test.echo")]);
    let error = host
        .call("test.echo", "hang", Value::Null)
        .await
        .expect_err("times out");
    assert_eq!(
        serde_json::to_value(&error).expect("serializes")["category"],
        "timed-out"
    );
}

#[tokio::test]
async fn a_plugin_gets_the_call_timeout_it_declares() {
    let manifest = json!({
        "id": "test.slow", "name": "Slow",
        "callTimeoutSecs": 60,
    })
    .to_string();
    let host = host(vec![Arc::new(Echo(manifest)), Echo::plugin("test.echo")]);
    assert_eq!(
        host.call("test.slow", "block", Value::Null).await.ok(),
        Some(Value::Null)
    );
    assert!(host.call("test.echo", "hang", Value::Null).await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn a_blocking_plugin_does_not_hold_up_the_caller() {
    let host = host(vec![Echo::plugin("test.echo")]);
    let error = host
        .call("test.echo", "block_until_told", Value::Null)
        .await
        .expect_err("times out");
    TOLD.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        serde_json::to_value(&error).expect("serializes")["category"],
        "timed-out"
    );
}
