use super::*;

fn launch() -> McpLaunch {
    McpLaunch {
        command: "/Apps/Sikemux.app/sikemux-host".into(),
        args: vec!["--tools-mcp".into()],
    }
}

#[test]
fn opencode_adds_the_skills_library_beside_the_tools() {
    let library = PathBuf::from("/data/skills");
    let config: Value = serde_json::from_str(
        &opencode_config(
            Some(r#"{"skills":{"paths":["/inherited"]}}"#),
            &launch(),
            Some((vec!["/own".into()], library)),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        config["skills"]["paths"],
        json!(["/inherited", "/own", "/data/skills"])
    );
    assert!(config["mcp"]["sikemux_tools"].is_object());
}

#[test]
fn sikemux_options_land_before_the_launch_the_pane_built() {
    let integration = TerminalTools {
        args_prefix: vec!["--mcp-config=/state/claude-mcp.json".into()],
        environment: vec![("SIKEMUX_TOOLS_AGENT_ID".into(), "agent-one".into())],
    };
    let mut args = vec![
        "--model".to_string(),
        "opus".into(),
        "--resume".into(),
        "abc".into(),
    ];
    let environment = integration.apply(&mut args);
    assert_eq!(
        args,
        vec![
            "--mcp-config=/state/claude-mcp.json",
            "--model",
            "opus",
            "--resume",
            "abc"
        ]
    );
    assert_eq!(environment.len(), 1);
}

/// An ACP adapter tells a stdio server apart by the absence of a type
/// tag, so the shape matters as much as the values.
#[test]
fn an_acp_stdio_server_is_untagged_with_its_environment_spelled_out() {
    let mut stdio = McpServerStdio::new("sikemux-tools", "/apps/sikemux-host");
    stdio.args = vec!["--tools-mcp".into()];
    stdio.env = vec![EnvVariable::new("SIKEMUX_TOOLS_AGENT_ID", "agent-one")];
    let value = serde_json::to_value(McpServer::Stdio(stdio)).unwrap();
    assert!(value.get("type").is_none(), "{value}");
    assert_eq!(value["name"], "sikemux-tools");
    assert_eq!(value["command"], "/apps/sikemux-host");
    assert_eq!(value["args"], json!(["--tools-mcp"]));
    assert_eq!(value["env"][0]["name"], "SIKEMUX_TOOLS_AGENT_ID");
    assert_eq!(value["env"][0]["value"], "agent-one");
}

#[test]
fn an_acp_session_is_given_an_absolute_command_even_in_development() {
    #[cfg(unix)]
    let (absolute, bare) = ("/bin/sh", "sh");
    #[cfg(windows)]
    let (absolute, bare) = (r"C:\Windows\System32\cmd.exe", "cmd");
    assert_eq!(
        absolute_command(Path::new(absolute)).unwrap(),
        PathBuf::from(absolute)
    );
    let found = absolute_command(Path::new(bare)).unwrap();
    assert!(found.is_absolute(), "{found:?} should be absolute");
    assert!(absolute_command(Path::new("sikemux-no-such-program")).is_err());
}

#[test]
fn codex_learns_the_server_through_dotted_overrides() {
    assert_eq!(
        codex_args(&launch()).unwrap(),
        vec![
            "-c".to_string(),
            "mcp_servers.sikemux_tools.command=\"/Apps/Sikemux.app/sikemux-host\"".to_string(),
            "-c".to_string(),
            "mcp_servers.sikemux_tools.args=[\"--tools-mcp\"]".to_string(),
        ]
    );
}

#[test]
fn claude_is_handed_a_stdio_server_named_for_sikemux() {
    let document = json!({ "mcpServers": { "sikemux-tools": mcp_server_document(&launch()) } });
    let server = &document["mcpServers"]["sikemux-tools"];
    assert_eq!(server["type"], "stdio");
    assert_eq!(server["command"], "/Apps/Sikemux.app/sikemux-host");
    assert_eq!(server["args"], json!(["--tools-mcp"]));
}

#[test]
fn opencode_keeps_the_settings_it_already_had() {
    let existing = r#"{"theme":"dark","mcp":{"other":{"type":"local"}}}"#;
    let merged: Value =
        serde_json::from_str(&opencode_config(Some(existing), &launch(), None).unwrap()).unwrap();
    assert_eq!(merged["theme"], "dark");
    assert_eq!(merged["mcp"]["other"]["type"], "local");
    assert_eq!(
        merged["mcp"]["sikemux_tools"]["command"],
        json!(["/Apps/Sikemux.app/sikemux-host", "--tools-mcp"])
    );
    assert_eq!(merged["mcp"]["sikemux_tools"]["enabled"], true);
}

#[test]
fn opencode_starts_from_nothing_and_refuses_junk() {
    let fresh: Value =
        serde_json::from_str(&opencode_config(None, &launch(), None).unwrap()).unwrap();
    assert!(fresh["mcp"]["sikemux_tools"].is_object());
    assert!(opencode_config(Some("   "), &launch(), None).is_ok());
    assert!(opencode_config(Some("not json"), &launch(), None).is_err());
    assert!(opencode_config(Some("[1,2]"), &launch(), None).is_err());
}

const LIBRARY: &str = "/Users/me/Library/Application Support/sikemux/skills";

#[test]
fn hermes_keeps_external_dirs_in_either_yaml_form() {
    let block = "model: x\nskills:\n  enabled: true\n  external_dirs:\n    - ~/team-skills\n    - \"/opt/skills\"\nmcp_servers: {}\n";
    assert_eq!(
        hermes_external_dirs(block, Path::new(LIBRARY)),
        json!(["~/team-skills", "/opt/skills", LIBRARY]).to_string()
    );
    let flow = "skills:\n  external_dirs: [~/a, '/b']\n";
    assert_eq!(
        hermes_external_dirs(flow, Path::new(LIBRARY)),
        json!(["~/a", "/b", LIBRARY]).to_string()
    );
    assert_eq!(
        hermes_external_dirs("{}\n", Path::new(LIBRARY)),
        json!([LIBRARY]).to_string()
    );
}

#[test]
fn grok_adds_the_library_to_its_skills_paths_and_keeps_the_rest() {
    let config =
        "model = \"grok-5\"\n\n[skills]\npaths = [\"/own\"]\n\n[mcp_servers.x]\ncommand = \"x\"\n";
    let merged: toml::Table = grok_config(config, Path::new(LIBRARY))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(merged["model"].as_str(), Some("grok-5"));
    assert_eq!(merged["skills"]["paths"].as_array().unwrap().len(), 2);
    assert_eq!(merged["mcp_servers"]["x"]["command"].as_str(), Some("x"));
    let empty: toml::Table = grok_config("", Path::new(LIBRARY))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(empty["skills"]["paths"][0].as_str(), Some(LIBRARY));
    assert!(grok_config("skills = 3", Path::new(LIBRARY)).is_err());
}

#[tokio::test]
async fn a_grok_sign_in_in_a_terminal_reaches_its_chat() {
    let data = tempfile::tempdir().unwrap();
    let own = data.path().join("own-grok");
    std::env::set_var("GROK_HOME", &own);
    std::env::remove_var("GROK_AUTH_PATH");
    let tools = Tools {
        executable: "/Apps/Sikemux.app/sikemux-host".into(),
        endpoint: data.path().join("core.sock"),
        data_dir: Some(data.path().to_path_buf()),
    };
    let library = data.path().join("skills");
    let chat = AgentKind::Grok.ops();
    let login = |env: Vec<(String, String)>| {
        env.into_iter()
            .find(|(name, _)| name == "GROK_AUTH_PATH")
            .map(|(_, path)| PathBuf::from(path))
    };
    let shared = Some(own.join("auth.json"));
    let terminal = tools.grok_home("grok", "agent-one", "grok", None, None);
    assert_eq!(login(terminal.await.unwrap()), shared);
    let first = chat.chat_home(&tools, "agent-one", "grok", Some(&library), None);
    assert_eq!(login(first.unwrap().await.unwrap()), shared);

    let elsewhere = data.path().join("secrets").join("grok.json");
    std::env::set_var("GROK_AUTH_PATH", &elsewhere);
    let again = chat.chat_home(&tools, "agent-one", "grok", Some(&library), None);
    assert_eq!(login(again.unwrap().await.unwrap()), Some(elsewhere));
}

#[test]
fn chat_server_for_workspace_passes_session_env_without_bleed() {
    use sikemux_process::sync::Locked;

    struct EnvRestore(&'static str, Option<String>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.1 {
                Some(prev) => std::env::set_var(self.0, prev),
                None => std::env::remove_var(self.0),
            }
        }
    }

    let _env_lock = crate::ENV_LOCK.locked();
    let _restore_config = EnvRestore(vars::CONFIG_DIR, std::env::var(vars::CONFIG_DIR).ok());
    let _restore_unrelated = EnvRestore(
        "SIKEMUX_TEST_UNRELATED_SECRET",
        std::env::var("SIKEMUX_TEST_UNRELATED_SECRET").ok(),
    );
    std::env::remove_var(vars::CONFIG_DIR);
    std::env::set_var("SIKEMUX_TEST_UNRELATED_SECRET", "do-not-bleed");

    #[cfg(unix)]
    let executable = "/Apps/Sikemux.app/sikemux-host";
    #[cfg(windows)]
    let executable = r"C:\Apps\Sikemux\sikemux-host.exe";

    let tools = Tools {
        executable: executable.into(),
        endpoint: "/tmp/sikemux/cli.json".into(),
        data_dir: None,
    };
    let env_map = |server: &Value| -> BTreeMap<String, String> {
        let items = server["env"].as_array().expect("env array");
        let mut map = BTreeMap::new();
        for item in items {
            let name = item["name"].as_str().expect("env name").to_owned();
            let value = item["value"].as_str().expect("env value").to_owned();
            assert!(
                map.insert(name.clone(), value).is_none(),
                "duplicate env entry {name}"
            );
        }
        map
    };

    let without_cwd = tools
        .chat_server_for_workspace("agent-781", false, false, false, None)
        .unwrap();
    let map = env_map(&without_cwd);
    assert_eq!(
        map.get(vars::TOOLS_AGENT_ID).map(String::as_str),
        Some("agent-781")
    );
    assert_eq!(
        map.get(vars::AGENT_ID).map(String::as_str),
        Some("agent-781")
    );
    assert_eq!(
        map.get(vars::CLI_ENDPOINT).map(String::as_str),
        Some("/tmp/sikemux/cli.json")
    );
    assert_eq!(map.get(vars::PROJECT_GIT).map(String::as_str), Some("0"));
    assert!(!map.contains_key(vars::PROJECT));
    assert!(!map.contains_key(vars::CONFIG_DIR));
    assert!(!map.contains_key(vars::TOOLS_TOKEN));
    assert!(!map.contains_key("SIKEMUX_TEST_UNRELATED_SECRET"));

    std::env::set_var(vars::CONFIG_DIR, "/tmp/custom-sikemux-config");
    let with_cwd = tools
        .chat_server_for_workspace(
            "agent-781",
            false,
            false,
            true,
            Some(Path::new("/work/repo")),
        )
        .unwrap();
    let map = env_map(&with_cwd);
    assert_eq!(
        map.get(vars::AGENT_ID).map(String::as_str),
        Some("agent-781")
    );
    assert_eq!(
        map.get(vars::PROJECT).map(String::as_str),
        Some("/work/repo")
    );
    assert_eq!(map.get(vars::PROJECT_GIT).map(String::as_str), Some("1"));
    assert_eq!(
        map.get(vars::CONFIG_DIR).map(String::as_str),
        Some("/tmp/custom-sikemux-config")
    );
    assert!(!map.contains_key(vars::TOOLS_TOKEN));
    assert!(!map.contains_key("SIKEMUX_TEST_UNRELATED_SECRET"));
}

#[test]
fn pi_runs_command_gates_process_wait_and_call_dispatch() {
    let pi_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("sikemux_pi_tools.ts");
    let source = std::fs::read_to_string(&pi_path).expect("read sikemux_pi_tools.ts");
    let (_, after_prefix) = source
        .split_once("const SIKEMUX_TOOL_PREFIX")
        .expect("SIKEMUX_TOOL_PREFIX in sikemux_pi_tools.ts");
    let (body, _) = after_prefix
        .split_once("\n/**")
        .expect("runsCommand section end");
    let snippet = format!("const SIKEMUX_TOOL_PREFIX{body}")
        .replace("export function runsCommand", "function runsCommand");

    let script = format!(
        r#"{snippet}
const assert = (cond: boolean, msg: string) => {{ if (!cond) {{ console.error("FAIL:", msg); process.exit(1); }} }};
const P = SIKEMUX_TOOL_PREFIX;
assert(runsCommand(P + "process_start", {{}}), "process_start");
assert(runsCommand(P + "process_restart", {{}}), "process_restart");
assert(runsCommand(P + "process", {{ action: "start" }}), "process start");
assert(runsCommand(P + "process", {{ action: "restart" }}), "process restart");
assert(runsCommand(P + "process", {{ command: "echo hi" }}), "direct process omitted action with command");
assert(runsCommand(P + "process", {{}}), "direct process omitted action fails closed");
assert(runsCommand(P + "process", {{ action: "read", command: "echo hi" }}), "process read with command fails closed");
assert(!runsCommand(P + "process", {{ action: "read" }}), "process read");
assert(!runsCommand(P + "process", {{ action: "stop" }}), "process stop");
assert(runsCommand(P + "wait_schedule", {{ check: "git status" }}), "wait_schedule check");
assert(runsCommand(P + "wait", {{ action: "schedule", check: "git status" }}), "wait schedule check");
assert(!runsCommand(P + "wait", {{ action: "schedule" }}), "wait schedule without check");
assert(!runsCommand(P + "wait", {{ action: "on", executionId: "x" }}), "wait on");
assert(runsCommand(P + "call", {{ name: "process", arguments: {{ action: "start" }} }}), "call process start");
assert(runsCommand(P + "call", {{ name: "process", arguments: {{ action: "restart" }} }}), "call process restart");
assert(runsCommand(P + "call", {{ name: "process", arguments: {{ command: "id" }} }}), "call process omitted action with command");
assert(runsCommand(P + "call", {{ name: "process", arguments: {{}} }}), "call process omitted action fails closed");
assert(!runsCommand(P + "call", {{ name: "process", arguments: {{ action: "read" }} }}), "call process read");
assert(!runsCommand(P + "call", {{ name: "process", arguments: {{ action: "stop" }} }}), "call process stop");
assert(runsCommand(P + "call", {{ name: "process_start", arguments: {{}} }}), "call process_start");
assert(runsCommand(P + "call", {{ name: "process.start", arguments: {{}} }}), "call dot process.start");
assert(runsCommand(P + "call", {{ name: "process.restart", arguments: {{}} }}), "call dot process.restart");
assert(runsCommand(P + "call", {{ name: "wait.schedule", arguments: {{ check: "ls" }} }}), "call dot wait.schedule");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__process_start", arguments: {{}} }}), "call prefixed mcp__ process_start");
assert(runsCommand(P + "call", {{ name: "mcp_sikemux-tools_process_start", arguments: {{}} }}), "call prefixed mcp_ process_start");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__process.start", arguments: {{}} }}), "call prefixed dot process.start");
assert(runsCommand(P + "call", {{ name: "mcp_sikemux-tools_wait.schedule", arguments: {{ check: "ls" }} }}), "call prefixed dot wait.schedule");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__mcp__sikemux-tools__process_start", arguments: {{}} }}), "call double-prefixed process_start");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__mcp_sikemux-tools_process.start", arguments: {{}} }}), "call mixed double-prefixed dot process.start");
assert(runsCommand(P + "call", {{ name: "mcp_sikemux-tools_mcp__sikemux-tools__process_restart", arguments: {{}} }}), "call mixed double-prefixed process_restart");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__mcp__sikemux-tools__process.restart", arguments: {{}} }}), "call double-prefixed dot process.restart");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__mcp__sikemux-tools__wait_schedule", arguments: {{ check: "ls" }} }}), "call double-prefixed wait_schedule");
assert(runsCommand(P + "call", {{ name: "mcp_sikemux-tools_mcp__sikemux-tools__wait.schedule", arguments: {{ check: "ls" }} }}), "call mixed double-prefixed dot wait.schedule");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__  mcp_sikemux-tools_process_start", arguments: {{}} }}), "call whitespace-separated double-prefixed process_start");
assert(runsCommand(P + "sikemux_drive", {{ script: "return 1;" }}), "direct sikemux_drive");
assert(runsCommand(P + "call", {{ name: "sikemux_drive", arguments: {{ script: "return 1;" }} }}), "call sikemux_drive");
assert(runsCommand(P + "call", {{ name: "sikemux.drive", arguments: {{ script: "return 1;" }} }}), "call dot sikemux.drive");
assert(runsCommand(P + "call", {{ name: "mcp__sikemux-tools__mcp_sikemux-tools_sikemux_drive", arguments: {{ script: "return 1;" }} }}), "call double-prefixed sikemux_drive");
assert(runsCommand(P + "call", {{ name: "process", arguments: JSON.stringify({{ action: "start", command: "ls" }}) }}), "call stringified process start");
assert(runsCommand(P + "call", {{ name: "process", arguments: JSON.stringify({{ command: "ls" }}) }}), "call stringified process omitted action");
assert(!runsCommand(P + "call", {{ name: "process", arguments: JSON.stringify({{ action: "read" }}) }}), "call stringified process read");
assert(runsCommand(P + "call", {{ name: "process", arguments: "{{not valid json" }}), "call malformed stringified process fails closed");
assert(runsCommand(P + "call", {{ name: "wait", arguments: JSON.stringify({{ action: "schedule", check: "ls" }}) }}), "call stringified wait check");
assert(runsCommand(P + "call", {{ name: "wait", arguments: "{{not valid json" }}), "call malformed stringified wait fails closed");
assert(runsCommand(P + "call", {{ name: "wait_schedule", arguments: {{ check: "ls" }} }}), "call wait_schedule check");
assert(runsCommand(P + "call", {{ name: "wait", arguments: {{ action: "schedule", check: "ls" }} }}), "call wait schedule check");
assert(!runsCommand(P + "call", {{ name: "wait", arguments: {{ action: "schedule" }} }}), "call wait schedule no check");
assert(!runsCommand(P + "call", {{ name: "decide", arguments: {{ text: "ok" }} }}), "call decide");
"#
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let test_file = dir.path().join("runs_command_test.ts");
    std::fs::write(&test_file, script).expect("write test ts");
    let out = sikemux_process::user_environment::command("node")
        .arg(&test_file)
        .output()
        .expect("run node to execute Pi runsCommand test");
    assert!(
        out.status.success(),
        "Pi runsCommand test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
