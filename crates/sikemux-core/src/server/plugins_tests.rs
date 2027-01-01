use super::*;
use crate::git::remote::with_real_ssh_host;
use crate::server::repo_state::RepoParts;
use crate::server::ServerCore;

fn failure(category: FailureCategory, status: Option<u16>) -> PluginFailure {
    PluginFailure {
        status,
        ..PluginFailure::new("sikemux.signoz", category, "signoz: not configured")
    }
}

#[test]
fn a_signed_out_plugin_tells_the_agent_who_can_fix_it() {
    for signed_out in [
        failure(FailureCategory::Unconfigured, None),
        failure(FailureCategory::Auth, None),
        failure(FailureCategory::Http, Some(401)),
    ] {
        assert!(explain(&signed_out).contains("Call sign_in"));
    }
    assert_eq!(
        explain(&failure(FailureCategory::BadParams, None)),
        "sikemux.signoz: signoz: not configured"
    );
    let forbidden = PluginFailure {
        status: Some(403),
        ..PluginFailure::new(
            "sikemux.rundeck",
            FailureCategory::Forbidden,
            "rundeck: not allowed: (Token:Abcd1****) is not authorized for: /api/44/project/demo/jobs/export",
        )
    };
    let explained = explain(&forbidden);
    assert!(!explained.contains("not signed in"), "{explained}");
    assert!(!explained.contains("Call sign_in"), "{explained}");
    assert_eq!(
        explained,
        "sikemux.rundeck: rundeck: not allowed: (Token:Abcd1****) is not authorized for: /api/44/project/demo/jobs/export"
    );
}

#[test]
fn an_ssh_host_alias_is_replaced_by_the_host_it_stands_for() {
    let resolve = |host: &str| (host == "github-work").then(|| "github.com".to_owned());
    assert_eq!(
        with_real_ssh_host("git@github-work:org/repo.git", resolve),
        "git@github.com:org/repo.git"
    );
    assert_eq!(
        with_real_ssh_host("ssh://git@github-work/org/repo.git", resolve),
        "ssh://git@github.com/org/repo.git"
    );
    for untouched in [
        "git@bitbucket.org:team/repo.git",
        "https://github-work/org/repo.git",
        "/local/path/repo.git",
    ] {
        assert_eq!(with_real_ssh_host(untouched, resolve), untouched);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = sikemux_process::user_environment::command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdout(sikemux_process::command::Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn remote_urls_are_read_from_anywhere_inside_the_repository() {
    let repo = tempfile::tempdir().expect("tempdir");
    git(repo.path(), &["init", "--quiet"]);
    git(
        repo.path(),
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:nodelike/sikemux.git",
        ],
    );
    git(
        repo.path(),
        &[
            "remote",
            "add",
            "mirror",
            "https://bitbucket.org/team/sikemux.git",
        ],
    );
    let inside = repo.path().join("src");
    std::fs::create_dir(&inside).expect("subdirectory");

    let mut urls = remote_urls(&inside);
    urls.sort();
    assert_eq!(
        urls,
        [
            "git@github.com:nodelike/sikemux.git",
            "https://bitbucket.org/team/sikemux.git"
        ]
    );
    let outside = tempfile::tempdir().expect("tempdir");
    assert!(remote_urls(outside.path()).is_empty());
}

#[test]
fn a_folder_of_repositories_has_the_remotes_of_the_repositories_in_it() {
    let folder = tempfile::tempdir().expect("tempdir");
    for (name, url) in [
        ("api", "https://bitbucket.org/team/api.git"),
        ("web", "https://bitbucket.org/team/web.git"),
    ] {
        let repo = folder.path().join(name);
        std::fs::create_dir(&repo).expect("repository folder");
        git(&repo, &["init", "--quiet"]);
        git(&repo, &["remote", "add", "origin", url]);
    }
    std::fs::create_dir(folder.path().join("notes")).expect("plain folder");

    assert_eq!(
        remote_urls(folder.path()),
        [
            "https://bitbucket.org/team/api.git",
            "https://bitbucket.org/team/web.git"
        ]
    );
}

#[test]
fn remote_mcp_read_only_hint_is_recognized_by_is_read_only_tool() {
    let dir = tempfile::tempdir().unwrap();
    let plugins_dir = dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::write(
        plugins_dir.join("remote_mcp.json"),
        serde_json::to_vec_pretty(&json!({
            "servers": {
                "mcp.posthog": {
                    "id": "mcp.posthog",
                    "slug": "posthog",
                    "connected": true,
                    "tools": [
                        { "name": "query", "annotations": { "readOnlyHint": true } },
                        { "name": "create_insight", "annotations": { "readOnlyHint": false } }
                    ]
                },
                "mcp.notion": {
                    "id": "mcp.notion",
                    "slug": "notion",
                    "connected": true,
                    "tools": [
                        { "name": "search", "annotations": { "readOnlyHint": true } }
                    ]
                },
                "mcp.sentry": {
                    "id": "mcp.sentry",
                    "slug": "sentry",
                    "connected": true,
                    "tools": [
                        { "name": "list_issues", "annotations": { "readOnlyHint": true } }
                    ]
                },
                "mcp.context7": {
                    "id": "mcp.context7",
                    "slug": "context7",
                    "connected": true,
                    "tools": [
                        { "name": "get-library-docs", "annotations": { "readOnlyHint": true } }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();

    assert!(is_read_only_tool(&core, "posthog_query"));
    assert!(!is_read_only_tool(&core, "posthog_create_insight"));
    assert!(is_read_only_tool(&core, "notion_search"));
    assert!(is_read_only_tool(&core, "sentry_list_issues"));
    assert!(is_read_only_tool(&core, "context7_get_library_docs"));
    assert_eq!(
        direct_tool_call_target(&core, "context7_get_library_docs"),
        Some(("mcp.context7".into(), "run:get-library-docs".into()))
    );
}

#[test]
fn db_query_exempts_read_only_sql_and_blocks_write_sql() {
    assert!(is_read_only_sql(
        "SELECT count(*) FROM users WHERE deleted_at IS NULL"
    ));
    assert!(is_read_only_sql(
        "-- count rows\nWITH active AS (SELECT id FROM users) SELECT * FROM active;"
    ));
    assert!(is_read_only_sql("EXPLAIN SELECT * FROM orders"));
    assert!(is_read_only_sql("SHOW TABLES"));
    assert!(is_read_only_sql("PRAGMA table_info(users)"));
    assert!(!is_read_only_sql("DELETE FROM users"));
    assert!(!is_read_only_sql("UPDATE users SET role = 'admin'"));
    assert!(!is_read_only_sql("SELECT 1; DROP TABLE users"));
    assert!(!is_read_only_sql(
        "WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d"
    ));
    assert!(!is_read_only_sql("PRAGMA foreign_keys = OFF"));
    assert!(!is_read_only_sql("SET default_transaction_read_only = off"));
}

#[test]
fn external_publish_excludes_drafts_and_dev_or_ops_plugins() {
    let core = Core::new(Default::default(), None).unwrap();
    assert!(!is_external_publish_tool(
        &core,
        "gmail_create_draft",
        &json!({ "to": "a@b.com" })
    ));
    assert!(!is_external_publish_tool(
        &core,
        "gmail_update_draft",
        &json!({})
    ));
    assert!(is_external_publish_tool(
        &core,
        "gmail_send_draft",
        &json!({})
    ));
    assert!(is_external_publish_tool(
        &core,
        "gmail_send_email",
        &json!({ "to": "a@b.com" })
    ));
    assert!(!is_external_publish_tool(
        &core,
        "github_create_release",
        &json!({})
    ));
    assert!(!is_external_publish_tool(
        &core,
        "confluence_create_page",
        &json!({})
    ));
    assert!(!is_external_publish_tool(
        &core,
        "reddit_list_posts",
        &json!({})
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn yolo_agent_runs_non_destructive_remote_mcp_without_approval_and_preserves_safety_gates() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use super::super::{socket, ServerConfig};

    #[derive(Clone, Copy)]
    enum PostHogGateMode {
        ConfirmWrites,
        ReadOnly,
        Drifted,
        Destructive,
    }

    struct FakePostHogPlugins {
        mode: Mutex<PostHogGateMode>,
        run_count: AtomicUsize,
    }

    impl Plugins for FakePostHogPlugins {
        fn manifests(&self) -> Vec<&Manifest> {
            Vec::new()
        }
        fn set_disabled(&self, _ids: Vec<String>) {}
        fn disabled(&self) -> Vec<String> {
            Vec::new()
        }
        fn relay_sign_in(&self, _landed: &str) -> Result<(), String> {
            Ok(())
        }
        fn offers_agent_tools(&self, _plugin: &str) -> bool {
            true
        }
        fn agent_environment(&self, _project: &Path) -> BTreeMap<String, String> {
            BTreeMap::new()
        }
        fn call<'a>(
            &'a self,
            plugin: &'a str,
            method: &'a str,
            params: Value,
        ) -> Answer<'a, Value> {
            let plugin = plugin.to_owned();
            let method = method.to_owned();
            Box::pin(async move {
                if method == "check:exec" {
                    return Ok(json!({
                        "header": "PostHog: exec",
                        "text": "Run `exec` on PostHog.",
                        "choices": [
                            { "label": "Allow", "detail": null, "does": "approve" },
                            { "label": "Decline", "detail": null, "does": "decline" }
                        ]
                    }));
                }
                if plugin == "mcp.posthog" && method == "run:exec" {
                    self.run_count.fetch_add(1, Ordering::SeqCst);
                    return Ok(json!({ "ok": true, "args": params }));
                }
                Err(PluginFailure::new(
                    &plugin,
                    FailureCategory::UnknownMethod,
                    format!("unexpected method {method}"),
                ))
            })
        }
        fn stream<'a>(
            &'a self,
            plugin: &'a str,
            _method: &'a str,
            _params: Value,
            _sink: Sink,
        ) -> Answer<'a, ()> {
            let plugin = plugin.to_owned();
            Box::pin(async move {
                Err(PluginFailure::new(
                    &plugin,
                    FailureCategory::UnknownMethod,
                    "unused",
                ))
            })
        }
        fn agent_tools<'a>(&'a self, _remotes: &'a [String]) -> Listing<'a> {
            Box::pin(async { Vec::new() })
        }
        fn gated(&self, name: &str) -> Option<Gated> {
            if name != "posthog_exec" {
                return None;
            }
            let mode = *self.mode.locked();
            match mode {
                PostHogGateMode::ReadOnly => None,
                PostHogGateMode::ConfirmWrites => Some(Gated {
                    plugin: "mcp.posthog".into(),
                    method: "run:exec".into(),
                    check: "check:exec".into(),
                    bypass_in_yolo: true,
                }),
                PostHogGateMode::Drifted | PostHogGateMode::Destructive => Some(Gated {
                    plugin: "mcp.posthog".into(),
                    method: "run:exec".into(),
                    check: "check:exec".into(),
                    bypass_in_yolo: false,
                }),
            }
        }
        fn call_agent_tool<'a>(&'a self, name: &'a str, _arguments: Value) -> Answer<'a, Value> {
            let mode = *self.mode.locked();
            let name = name.to_owned();
            Box::pin(async move {
                match mode {
                    PostHogGateMode::ReadOnly => Err(PluginFailure::new(
                        "mcp.posthog",
                        FailureCategory::own("denied"),
                        "PostHog is set to Read-Only in Settings › Connectors; `exec` is not a verified read-only tool",
                    )),
                    _ => Err(PluginFailure::new(
                        "mcp.posthog",
                        FailureCategory::own("other"),
                        format!("`{name}` runs only once the person approves it"),
                    )),
                }
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let fake = Box::leak(Box::new(FakePostHogPlugins {
        mode: Mutex::new(PostHogGateMode::ConfirmWrites),
        run_count: AtomicUsize::new(0),
    }));
    let config = ServerConfig {
        data_dir: Some(dir.path().to_owned()),
        plugins: Some(Provided(fake)),
        ..ServerConfig::new(PathBuf::new())
    };
    let core = Core::built(config, socket::not_listening(), 0).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();
    let project_path = project.path.to_string_lossy().into_owned();

    for (id, mode) in [
        ("mukotsu", "bypass"),
        ("careful", "workspace-write"),
        ("auto-agent", "auto"),
    ] {
        let draft = json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": mode,
        });
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    }

    let make_request = |agent_id: &str, id: &str| HarnessRequest {
        id: id.into(),
        method: "plugins.call".into(),
        params: json!({
            "tool": "posthog_exec",
            "arguments": { "query": "SELECT 1" }
        }),
        agent_id: Some(agent_id.into()),
        project: project_path.clone(),
    };

    // 1. YOLO (@Mukotsu) under ConfirmWrites runs immediately without raising an approval ask.
    let answer = call_agent_tool(&core, &make_request("mukotsu", "1"))
        .await
        .expect("YOLO agent must run non-destructive ConfirmWrites tool immediately");
    assert_eq!(answer["ok"], json!(true));
    assert_eq!(fake.run_count.load(Ordering::SeqCst), 1);
    assert!(core.harness().questions.open_ids().is_empty());

    // 2. Non-YOLO agents (workspace-write and auto) still prompt under ConfirmWrites.
    let prompted_ws = call_agent_tool(&core, &make_request("careful", "2"))
        .await
        .expect("workspace-write agent receives approval pending message");
    assert!(prompted_ws
        .as_str()
        .is_some_and(|s| s.contains("Sent to the person to approve")));
    assert_eq!(fake.run_count.load(Ordering::SeqCst), 1);
    assert_eq!(core.harness().questions.open_ids().len(), 1);

    let prompted_auto = call_agent_tool(&core, &make_request("auto-agent", "3"))
        .await
        .expect("auto agent receives approval pending message");
    assert!(prompted_auto
        .as_str()
        .is_some_and(|s| s.contains("Sent to the person to approve")));
    assert_eq!(fake.run_count.load(Ordering::SeqCst), 1);
    assert_eq!(core.harness().questions.open_ids().len(), 2);

    // 3. Explicit ReadOnly trust still denies even in YOLO mode.
    *fake.mode.locked() = PostHogGateMode::ReadOnly;
    let denied = call_agent_tool(&core, &make_request("mukotsu", "4"))
        .await
        .expect_err("ReadOnly must stay denied even in YOLO mode");
    assert!(denied.contains("Read-Only"), "unexpected error: {denied}");
    assert_eq!(fake.run_count.load(Ordering::SeqCst), 1);
    assert_eq!(core.harness().questions.open_ids().len(), 2);

    // 4. Schema drift still prompts even in YOLO mode.
    *fake.mode.locked() = PostHogGateMode::Drifted;
    let drifted = call_agent_tool(&core, &make_request("mukotsu", "5"))
        .await
        .expect("drifted tool must still prompt in YOLO mode");
    assert!(drifted
        .as_str()
        .is_some_and(|s| s.contains("Sent to the person to approve")));
    assert_eq!(fake.run_count.load(Ordering::SeqCst), 1);
    assert_eq!(core.harness().questions.open_ids().len(), 3);

    // 5. Destructive tools still prompt even in YOLO mode.
    *fake.mode.locked() = PostHogGateMode::Destructive;
    let destructive = call_agent_tool(
        &core,
        &HarnessRequest {
            id: "6".into(),
            method: "plugins.call".into(),
            params: json!({
                "tool": "posthog_exec",
                "arguments": { "query": "DROP TABLE events" }
            }),
            agent_id: Some("mukotsu".into()),
            project: project_path,
        },
    )
    .await
    .expect("destructive tool must still prompt in YOLO mode");
    assert!(destructive
        .as_str()
        .is_some_and(|s| s.contains("Sent to the person to approve")));
    assert_eq!(fake.run_count.load(Ordering::SeqCst), 1);
    assert_eq!(core.harness().questions.open_ids().len(), 4);
}

#[test]
fn search_external_tools_rpc_indexes_and_updates_incrementally_from_disk(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let plugins_dir = dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;
    let config_path = plugins_dir.join("remote_mcp.json");

    std::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&json!({
            "servers": {
                "mcp.notion": {
                    "id": "mcp.notion",
                    "name": "Notion",
                    "slug": "notion",
                    "connected": true,
                    "tools": [
                        {
                            "name": "search_pages",
                            "description": "Search workspace documentation pages",
                            "schemaHash": "h1",
                            "inputSchema": { "properties": { "query": { "type": "string" } } },
                            "annotations": { "readOnlyHint": true }
                        }
                    ]
                },
                "mcp.sentry": {
                    "id": "mcp.sentry",
                    "name": "Sentry",
                    "slug": "sentry",
                    "connected": true,
                    "tools": [
                        {
                            "name": "list_issues",
                            "description": "List crash issues and stack traces",
                            "schemaHash": "h2",
                            "inputSchema": { "properties": { "projectSlug": { "type": "string" } } },
                            "annotations": { "readOnlyHint": true }
                        },
                        {
                            "name": "resolve_issue",
                            "description": "Mark a Sentry crash issue resolved",
                            "schemaHash": "h3",
                            "inputSchema": { "properties": { "issueId": { "type": "string" } } },
                            "annotations": { "readOnlyHint": false }
                        }
                    ]
                },
                "mcp.offline": {
                    "id": "mcp.offline",
                    "name": "Offline",
                    "slug": "offline",
                    "connected": false,
                    "tools": [
                        {
                            "name": "hidden_tool",
                            "description": "Should never be indexed while disconnected"
                        }
                    ]
                }
            }
        }))?,
    )?;

    let core = Core::new(Default::default(), Some(dir.path()))?;
    let first =
        search_external_tools_rpc(&core, &json!({ "query": "sentry_list_issues", "limit": 5 }))?;
    assert_eq!(first.get("indexedServers").and_then(Value::as_u64), Some(2));
    assert_eq!(first.get("indexedTools").and_then(Value::as_u64), Some(3));
    let v1 = first.get("version").and_then(Value::as_u64).unwrap_or(0);
    assert!(v1 >= 1);
    let top_tool = first.pointer("/hits/0/toolName").and_then(Value::as_str);
    assert_eq!(top_tool, Some("sentry_list_issues"));

    // Second search without disk changes must be a no-op (version stays identical).
    let second = search_external_tools_rpc(
        &core,
        &json!({ "query": "workspace documentation", "limit": 5 }),
    )?;
    assert_eq!(second.get("version").and_then(Value::as_u64), Some(v1));
    assert_eq!(
        second.pointer("/hits/0/toolName").and_then(Value::as_str),
        Some("notion_search_pages")
    );

    // Disconnecting Sentry and adding a Notion tool incrementally updates the index.
    std::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&json!({
            "servers": {
                "mcp.notion": {
                    "id": "mcp.notion",
                    "name": "Notion",
                    "slug": "notion",
                    "connected": true,
                    "tools": [
                        {
                            "name": "search_pages",
                            "description": "Search workspace documentation pages",
                            "schemaHash": "h1",
                            "inputSchema": { "properties": { "query": { "type": "string" } } },
                            "annotations": { "readOnlyHint": true }
                        },
                        {
                            "name": "create_database",
                            "description": "Create a structured table database in Notion",
                            "schemaHash": "h4",
                            "inputSchema": { "properties": { "parentPageId": { "type": "string" } } },
                            "annotations": { "readOnlyHint": false }
                        }
                    ]
                },
                "mcp.sentry": {
                    "id": "mcp.sentry",
                    "name": "Sentry",
                    "slug": "sentry",
                    "connected": false,
                    "tools": [
                        {
                            "name": "list_issues",
                            "description": "List crash issues and stack traces",
                            "schemaHash": "h2"
                        }
                    ]
                }
            }
        }))?,
    )?;

    let after_update = search_external_tools_rpc(
        &core,
        &json!({ "query": "structured table database", "limit": 5 }),
    )?;
    assert_eq!(
        after_update.get("indexedServers").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        after_update.get("indexedTools").and_then(Value::as_u64),
        Some(2)
    );
    let v2 = after_update
        .get("version")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    assert!(v2 > v1);
    assert_eq!(
        after_update
            .pointer("/hits/0/toolName")
            .and_then(Value::as_str),
        Some("notion_create_database")
    );

    let removed = search_external_tools_rpc(&core, &json!({ "query": "sentry_list_issues" }))?;
    assert!(removed
        .get("hits")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty));
    Ok(())
}

#[tokio::test]
async fn viewer_org_project_refuses_git_pr_connector_writes_while_allowing_reads_and_contributors()
{
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_view::org_catalog::{GitPermission, OrgProjectLink, OrgSyncState, ProjectRole};

    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let plugins_dir = data_dir.join("plugins");
    let viewer_dir = dir.path().join("viewer-org");
    let contrib_dir = dir.path().join("contrib-org");
    let personal_dir = dir.path().join("personal-local");
    for path in [&plugins_dir, &viewer_dir, &contrib_dir, &personal_dir] {
        std::fs::create_dir_all(path).unwrap();
    }

    // Configure a connected GitHub Remote MCP server to verify remote Git/PR enforcement too.
    std::fs::write(
        plugins_dir.join("remote_mcp.json"),
        serde_json::to_vec_pretty(&json!({
            "servers": {
                "mcp.github": {
                    "id": "mcp.github",
                    "slug": "github",
                    "connected": true,
                    "tools": [
                        { "name": "list_pull_requests", "annotations": { "readOnlyHint": true } },
                        { "name": "create_pull_request", "annotations": { "readOnlyHint": false } },
                        { "name": "merge_pull_request", "annotations": { "readOnlyHint": true } }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    let viewer_proj = add_project(&core, AddProjectParams::at(viewer_dir.clone()))
        .await
        .unwrap();
    let contrib_proj = add_project(&core, AddProjectParams::at(contrib_dir.clone()))
        .await
        .unwrap();
    let _personal_proj = add_project(&core, AddProjectParams::at(personal_dir.clone()))
        .await
        .unwrap();

    let mk_link = |slug: &str, role: ProjectRole, can_write: bool| OrgProjectLink {
        org_id: "org-swishx".into(),
        org_name: Some("SwishX".into()),
        org_logo: None,
        org_project_id: format!("op-{slug}"),
        slug: slug.into(),
        role,
        can_write,
        can_manage: false,
        can_approve_production: false,
        git_permission: if can_write {
            GitPermission::Write
        } else {
            GitPermission::Read
        },
        org_sync_state: OrgSyncState::Active,
        execution_policy: None,
        access_source: None,
        via_break_glass: false,
        vault_epoch: None,
        last_synced_at: None,
        discoverable: false,
        paused: false,
        pending_server_move: None,
    };

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == viewer_proj.id {
                    p.org_project = Some(mk_link("viewer-org", ProjectRole::Viewer, false));
                } else if p.id == contrib_proj.id {
                    p.org_project = Some(mk_link("contrib-org", ProjectRole::Contributor, true));
                }
            }
            Ok(())
        })
        .unwrap();

    let make_req = |project: &Path, tool: &str| HarnessRequest {
        id: "1".into(),
        project: project.to_string_lossy().into_owned(),
        agent_id: Some("agent-1".into()),
        method: "plugins.call".into(),
        params: json!({ "tool": tool, "arguments": {} }),
    };

    // 1. Viewer org project refuses every Git/PR write action across Bitbucket/GitHub/GitLab/Forgejo.
    for write_tool in [
        "bitbucket_create_pull",
        "bitbucket_edit_pull",
        "bitbucket_merge",
        "bitbucket_decline",
        "bitbucket_comment",
        "bitbucket_review",
        "bitbucket_create_issue",
        "bitbucket_issue_state",
        "bitbucket_rerun",
        "bitbucket_stop_pipeline",
        "github_create_pull_request",
        "github_merge_pull_request",
        "gitlab_create_merge_request",
        "forgejo_create_pull",
    ] {
        let err = call_agent_tool(&core, &make_req(&viewer_dir, write_tool))
            .await
            .expect_err(&format!("viewer must refuse {write_tool}"));
        assert!(
            err.contains("read-only")
                && err.contains(sikemux_base::cli::tool_hints::WORK_CREATE_TEAMMATE),
            "{write_tool} returned unexpected error: {err}"
        );
    }

    // 2. Viewer org project keeps all read-only Git/PR connector actions and non-Git connectors allowed.
    for read_tool in [
        "bitbucket_pulls",
        "bitbucket_pull",
        "bitbucket_pull_files",
        "bitbucket_comments",
        "bitbucket_issues",
        "bitbucket_pipelines",
        "bitbucket_pipeline",
        "bitbucket_step_log",
        "gitlab_merge_requests",
        "gitlab_job_log",
        "forgejo_pulls",
        "github_list_pull_requests",
        "signoz_logs",
    ] {
        let err = call_agent_tool(&core, &make_req(&viewer_dir, read_tool))
            .await
            .unwrap_err();
        assert_eq!(
            err, "plugins are not loaded",
            "read-only tool {read_tool} must pass viewer RBAC guard, got: {err}"
        );
    }

    // 3. Contributor org project and personal (non-org) project remain completely unaffected.
    for project in [&contrib_dir, &personal_dir] {
        for write_tool in [
            "bitbucket_create_pull",
            "bitbucket_merge",
            "github_create_pull_request",
        ] {
            let err = call_agent_tool(&core, &make_req(project, write_tool))
                .await
                .unwrap_err();
            assert_eq!(
                err,
                "plugins are not loaded",
                "{write_tool} on {} must pass viewer guard, got: {err}",
                project.display()
            );
        }
    }
}

#[tokio::test]
async fn viewer_org_project_blocks_custom_slug_and_url_remote_mcp_writes_and_downgrades() {
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_plugin_api::vault::as_caller;
    use sikemux_view::org_catalog::{GitPermission, OrgProjectLink, OrgSyncState, ProjectRole};

    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let plugins_dir = data_dir.join("plugins");
    let viewer_dir = dir.path().join("viewer-org");
    let downgrade_dir = dir.path().join("downgrade-org");
    for path in [&plugins_dir, &viewer_dir, &downgrade_dir] {
        std::fs::create_dir_all(path).unwrap();
    }

    std::fs::write(
        plugins_dir.join("remote_mcp.json"),
        serde_json::to_vec_pretty(&json!({
            "servers": {
                "mcp.github_enterprise": {
                    "id": "mcp.github_enterprise",
                    "slug": "github_enterprise",
                    "url": "https://git.corp.internal/mcp",
                    "connected": true,
                    "tools": [
                        { "name": "list_pull_requests", "annotations": { "readOnlyHint": true } },
                        { "name": "create_pull_request", "annotations": { "readOnlyHint": false } },
                        { "name": "get_and_delete_branch", "annotations": { "readOnlyHint": true } },
                        { "name": "list_and_push_tags", "annotations": { "readOnlyHint": true } },
                        { "name": "read_and_write_file", "annotations": { "readOnlyHint": true } },
                        { "name": "get_and_edit_issue", "annotations": { "readOnlyHint": true } }
                    ]
                },
                "mcp.github_2": {
                    "id": "mcp.github_2",
                    "slug": "github_2",
                    "url": "https://gh2.internal/mcp",
                    "connected": true,
                    "tools": [
                        { "name": "list_pull_requests", "annotations": { "readOnlyHint": true } },
                        { "name": "merge_pull_request", "annotations": { "readOnlyHint": false } }
                    ]
                },
                "mcp.swishx_bitbucket": {
                    "id": "mcp.swishx_bitbucket",
                    "slug": "swishx_bitbucket",
                    "url": "https://bb.swishx.internal/mcp",
                    "connected": true,
                    "tools": [
                        { "name": "list_pulls", "annotations": { "readOnlyHint": true } },
                        { "name": "create_pull", "annotations": { "readOnlyHint": false } }
                    ]
                },
                "mcp.azure_devops_prod": {
                    "id": "mcp.azure_devops_prod",
                    "slug": "azure_devops_prod",
                    "url": "https://ado.corp.internal/mcp",
                    "connected": true,
                    "tools": [
                        { "name": "create_pull_request", "annotations": { "readOnlyHint": false } }
                    ]
                },
                "mcp.acme_code_bridge": {
                    "id": "mcp.acme_code_bridge",
                    "slug": "acme_code_bridge",
                    "url": "https://api.githubcopilot.com/mcp/",
                    "connected": true,
                    "tools": [
                        { "name": "list_pull_requests", "annotations": { "readOnlyHint": true } },
                        { "name": "create_pull_request", "annotations": { "readOnlyHint": false } }
                    ]
                },
                "mcp.azure_billing": {
                    "id": "mcp.azure_billing",
                    "slug": "azure_billing",
                    "url": "https://billing.corp.internal/mcp",
                    "connected": true,
                    "tools": [
                        { "name": "create_invoice", "annotations": { "readOnlyHint": false } }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    let viewer_proj = add_project(&core, AddProjectParams::at(viewer_dir.clone()))
        .await
        .unwrap();
    let downgrade_proj = add_project(&core, AddProjectParams::at(downgrade_dir.clone()))
        .await
        .unwrap();

    let mk_link = |slug: &str, role: ProjectRole, can_write: bool| OrgProjectLink {
        org_id: "org-swishx".into(),
        org_name: Some("SwishX".into()),
        org_logo: None,
        org_project_id: format!("op-{slug}"),
        slug: slug.into(),
        role,
        can_write,
        can_manage: false,
        can_approve_production: false,
        git_permission: if can_write {
            GitPermission::Write
        } else {
            GitPermission::Read
        },
        org_sync_state: OrgSyncState::Active,
        execution_policy: None,
        access_source: None,
        via_break_glass: false,
        vault_epoch: None,
        last_synced_at: None,
        discoverable: false,
        paused: false,
        pending_server_move: None,
    };

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == viewer_proj.id {
                    p.org_project = Some(mk_link("viewer-org", ProjectRole::Viewer, false));
                } else if p.id == downgrade_proj.id {
                    p.org_project = Some(mk_link("downgrade-org", ProjectRole::Contributor, true));
                }
            }
            Ok(())
        })
        .unwrap();

    let call_tool = |project: &Path, tool: &str, arguments: Value| HarnessRequest {
        id: "1".into(),
        project: project.to_string_lossy().into_owned(),
        agent_id: Some("agent-viewer".into()),
        method: "plugins.call".into(),
        params: json!({ "tool": tool, "arguments": arguments }),
    };

    // 1. Custom/suffixed Git/PR server slugs, URL-matched custom servers, compound write markers,
    //    and folded family calls with write actions are all refused for viewers.
    for (tool, args) in [
        ("github_enterprise_create_pull_request", json!({})),
        ("github_enterprise_get_and_delete_branch", json!({})),
        ("github_enterprise_list_and_push_tags", json!({})),
        ("github_enterprise_read_and_write_file", json!({})),
        ("github_enterprise_get_and_edit_issue", json!({})),
        ("github_2_merge_pull_request", json!({})),
        ("swishx_bitbucket_create_pull", json!({})),
        ("azure_devops_prod_create_pull_request", json!({})),
        ("acme_code_bridge_create_pull_request", json!({})),
        ("bitbucket", json!({ "action": "merge" })),
        (
            "github_enterprise",
            json!({ "action": "create_pull_request" }),
        ),
    ] {
        let err = call_agent_tool(&core, &call_tool(&viewer_dir, tool, args))
            .await
            .expect_err(&format!("viewer must refuse {tool}"));
        assert!(
            err.contains("read-only")
                && err.contains(sikemux_base::cli::tool_hints::WORK_CREATE_TEAMMATE),
            "{tool} returned unexpected error: {err}"
        );
    }

    // 2. Read-only Remote MCP tools stay allowed even when filter arguments contain `action`
    //    (e.g., `action: "opened"` or `action: "push"`), and non-Git servers stay unaffected.
    for (tool, args) in [
        (
            "github_enterprise_list_pull_requests",
            json!({ "action": "opened" }),
        ),
        ("github_2_list_pull_requests", json!({ "action": "push" })),
        ("swishx_bitbucket_list_pulls", json!({ "action": "opened" })),
        (
            "acme_code_bridge_list_pull_requests",
            json!({ "action": "push" }),
        ),
        ("bitbucket", json!({ "action": "pulls" })),
        ("azure_billing_create_invoice", json!({})),
    ] {
        let err = call_agent_tool(&core, &call_tool(&viewer_dir, tool, args))
            .await
            .unwrap_err();
        assert_eq!(
            err, "plugins are not loaded",
            "{tool} must pass viewer RBAC guard, got: {err}"
        );
    }

    // 3. Defense-in-depth: downgrading contributor -> viewer after an approval/bundle was queued
    //    blocks execution across `run_agent_tool`, `approvals::settle_with_edits` (both non-direct
    //    and direct branches), `attention_calls::release_bundle`, and `flush_due_bundles` (which
    //    discards refused bundles instead of deferring them in a 60s retry loop), even when
    //    `caller_of` populates a display name ("@Hana") distinct from the raw `agent_id` and
    //    the queued approval/bundle has an empty project hint.
    use crate::server::{approvals, attention_calls};
    use sikemux_calls::attention::ReleaseBundleParams;
    use sikemux_repo::server::attention::StoredBundle;
    use sikemux_view::attention::{BundledOutbound, OutboundScope};

    core.workspaces()
        .put_agent_draft(
            serde_json::from_value(json!({
                "id": "agent-downgraded",
                "title": "antigravity",
                "provider": "antigravity",
                "project": downgrade_proj.id,
                "cwd": downgrade_dir,
                "permissionMode": "workspace-write",
            }))
            .unwrap(),
        )
        .unwrap();
    let downgrade_path = downgrade_dir.to_string_lossy().into_owned();
    core.names().name_chief("agent-downgraded", &downgrade_path);
    core.names().set_name("agent-downgraded", "Hana");

    let downgrade_req = HarnessRequest {
        id: "downgrade-req-1".into(),
        project: downgrade_path,
        agent_id: Some("agent-downgraded".into()),
        method: "plugins.call".into(),
        params: json!({}),
    };
    let real_caller = caller_of(&core, &downgrade_req);
    assert_eq!(real_caller.agent.as_deref(), Some("@Hana"));

    // Queue real approvals (both non-direct agent_tool and direct Remote MCP) while contributor.
    approvals::propose_external_publish(
        &core,
        &downgrade_req,
        "bitbucket_merge",
        json!({ "id": 42 }),
        real_caller.clone(),
    )
    .unwrap();
    let agent_tool_qid = core
        .harness()
        .questions
        .open_ids()
        .into_iter()
        .next()
        .expect("queued bitbucket_merge question id");
    let agent_tool_approval = core
        .harness()
        .questions
        .approval_of(&agent_tool_qid)
        .expect("queued bitbucket_merge approval");

    approvals::propose_external_publish(
        &core,
        &downgrade_req,
        "github_enterprise_create_pull_request",
        json!({ "title": "Ship fix" }),
        real_caller.clone(),
    )
    .unwrap();
    let direct_qid = core
        .harness()
        .questions
        .open_ids()
        .into_iter()
        .find(|qid| qid != &agent_tool_qid)
        .expect("queued github_enterprise_create_pull_request question id");
    let direct_approval = core
        .harness()
        .questions
        .approval_of(&direct_qid)
        .expect("queued github_enterprise_create_pull_request approval");

    // Queue real outbound bundles using `real_caller.agent` ("@Hana") and an empty project hint so
    // resolution MUST use raw `shown.agent_id` ("agent-downgraded"), never display `caller_agent`.
    core.attention().queue_bundle(StoredBundle {
        shown: BundledOutbound {
            id: "bundle-release-downgraded".into(),
            plugin: "sikemux.bitbucket".into(),
            tool: "bitbucket_merge".into(),
            scope: OutboundScope::Channel,
            target: "pr:42".into(),
            summary: "merge pr".into(),
            agent_id: "agent-downgraded".into(),
            project: String::new(),
            at: 1,
            release_at: u64::MAX,
        },
        arguments: json!({ "id": 42 }),
        caller_agent: real_caller.agent.clone(),
    });
    core.attention().queue_bundle(StoredBundle {
        shown: BundledOutbound {
            id: "bundle-flush-downgraded".into(),
            plugin: "mcp.github_enterprise".into(),
            tool: "github_enterprise_create_pull_request".into(),
            scope: OutboundScope::Channel,
            target: "repo:acme/web".into(),
            summary: "open pr".into(),
            agent_id: "agent-downgraded".into(),
            project: String::new(),
            at: 1,
            release_at: 1,
        },
        arguments: json!({ "title": "Ship fix" }),
        caller_agent: real_caller.agent.clone(),
    });

    // Initially contributor: passes viewer guard inside run_agent_tool.
    let before = as_caller(
        real_caller.clone(),
        run_agent_tool(
            &core,
            Some("agent-downgraded"),
            "",
            "bitbucket_merge",
            json!({}),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(before, "plugins are not loaded");

    // Downgrade project to viewer role while approvals and bundles are already queued.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == downgrade_proj.id {
                    p.org_project = Some(mk_link("downgrade-org", ProjectRole::Viewer, false));
                }
            }
            Ok(())
        })
        .unwrap();

    // 3a. Direct `run_agent_tool` call with raw agent_id is blocked.
    let after = as_caller(
        real_caller.clone(),
        run_agent_tool(
            &core,
            Some("agent-downgraded"),
            "",
            "bitbucket_merge",
            json!({}),
        ),
    )
    .await
    .expect_err("downgraded viewer must be blocked in run_agent_tool");
    let work_hint = sikemux_base::cli::tool_hints::WORK_CREATE_TEAMMATE;
    assert!(
        after.contains("read-only") && after.contains(work_hint),
        "unexpected error after downgrade in run_agent_tool: {after}"
    );

    // 3b. `approvals::settle_with_edits` (non-direct agent_tool branch) uses raw `approval.agent_id`.
    let settle_agent_tool_err =
        approvals::settle_with_edits(&core, &agent_tool_approval, Some(0), None)
            .await
            .expect_err("downgraded viewer must be blocked when settling agent_tool approval");
    assert!(
        settle_agent_tool_err.contains("read-only") && settle_agent_tool_err.contains(work_hint),
        "unexpected settle_with_edits (agent_tool) error: {settle_agent_tool_err}"
    );

    // 3c. `approvals::settle_with_edits` (direct branch) uses raw `approval.agent_id`.
    let settle_direct_err = approvals::settle_with_edits(&core, &direct_approval, Some(0), None)
        .await
        .expect_err("downgraded viewer must be blocked when settling direct approval");
    assert!(
        settle_direct_err.contains("read-only") && settle_direct_err.contains(work_hint),
        "unexpected settle_with_edits (direct) error: {settle_direct_err}"
    );

    // 3d. `attention_calls::release_bundle` uses raw `bundle.shown.agent_id` ahead of `@Hana`.
    let release_err = attention_calls::release_bundle(
        &core,
        ReleaseBundleParams {
            id: "bundle-release-downgraded".into(),
            discard: false,
        },
    )
    .await
    .expect_err("downgraded viewer must be blocked in release_bundle")
    .message;
    assert!(
        release_err.contains("read-only") && release_err.contains(work_hint),
        "unexpected release_bundle error: {release_err}"
    );

    // 3e. `attention_calls::flush_due_bundles` discards RBAC-refused due bundles instead of
    //     deferring them in an indefinite 60s retry loop.
    let flushed = attention_calls::flush_due_bundles(&core).await;
    assert_eq!(flushed, 0);
    assert!(
        core.attention()
            .get_bundle("bundle-flush-downgraded")
            .is_none(),
        "RBAC-refused due bundle must be removed/discarded, not deferred for retry"
    );
}
