use super::*;
use crate::server::ServerCore;

#[test]
fn resolve_harness_accepts_canonical_and_alias_names() {
    assert_eq!(resolve_harness("agy").map(|e| e.kind), Some("antigravity"));
    assert_eq!(
        resolve_harness("Antigravity").map(|e| e.kind),
        Some("antigravity")
    );
    assert_eq!(resolve_harness("claude").map(|e| e.kind), Some("claude"));
    assert_eq!(resolve_harness("codex").map(|e| e.kind), Some("codex"));
    assert_eq!(resolve_harness("grok").map(|e| e.kind), Some("grok"));
    assert_eq!(
        resolve_harness("opencode").map(|e| e.kind),
        Some("opencode")
    );
    assert!(resolve_harness("nonexistent").is_none());
}

#[tokio::test]
async fn sign_in_tool_rejects_unknown_or_teammate_hosts() {
    let core = Arc::new(Core::new(sikemux_wire::protocol::BuildIdentity::default(), None).unwrap());
    let request = HarnessRequest {
        id: "1".into(),
        method: "plugins.signin".into(),
        params: json!({
            "harnesses": ["antigravity"],
            "host": "teammate-org-host",
            "why": "run a build on remote host"
        }),
        agent_id: Some("agent-test".into()),
        project: String::new(),
    };
    let err = tool(&core, &request).await.unwrap_err();
    assert!(
        err.contains("own linked host") || err.contains("own hosts"),
        "unexpected error: {err}"
    );
}

struct FakeAwsPlugins {
    manifest: super::super::plugins::Manifest,
    signed_in: std::sync::atomic::AtomicBool,
}

impl super::super::plugins::Plugins for FakeAwsPlugins {
    fn manifests(&self) -> Vec<&super::super::plugins::Manifest> {
        vec![&self.manifest]
    }

    fn set_disabled(&self, _ids: Vec<String>) {}

    fn disabled(&self) -> Vec<String> {
        Vec::new()
    }

    fn relay_sign_in(&self, _landed: &str) -> Result<(), String> {
        Ok(())
    }

    fn offers_agent_tools(&self, _plugin: &str) -> bool {
        false
    }

    fn agent_environment(
        &self,
        _project: &std::path::Path,
    ) -> std::collections::BTreeMap<String, String> {
        Default::default()
    }

    fn call<'a>(
        &'a self,
        plugin: &'a str,
        method: &'a str,
        _params: Value,
    ) -> super::super::plugins::Answer<'a, Value> {
        let authed = self.signed_in.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if plugin == "sikemux.aws" && method == "status" {
                Ok(json!({
                    "configured": authed,
                    "ok": authed,
                    "authFailed": !authed,
                    "message": null,
                }))
            } else {
                Err(PluginFailure::new(
                    plugin,
                    FailureCategory::UnknownMethod,
                    "unknown",
                ))
            }
        })
    }

    fn stream<'a>(
        &'a self,
        plugin: &'a str,
        _method: &'a str,
        _params: Value,
        _sink: super::super::plugins::Sink,
    ) -> super::super::plugins::Answer<'a, ()> {
        Box::pin(async move {
            Err(PluginFailure::new(
                plugin,
                FailureCategory::UnknownMethod,
                "unknown",
            ))
        })
    }

    fn agent_tools<'a>(&'a self, _remotes: &'a [String]) -> super::super::plugins::Listing<'a> {
        Box::pin(async { Vec::new() })
    }

    fn gated(&self, _name: &str) -> Option<super::super::plugins::Gated> {
        None
    }

    fn call_agent_tool<'a>(
        &'a self,
        plugin: &'a str,
        _arguments: Value,
    ) -> super::super::plugins::Answer<'a, Value> {
        Box::pin(async move {
            Err(PluginFailure::new(
                plugin,
                FailureCategory::UnknownMethod,
                "unknown",
            ))
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn completing_connector_and_harness_sign_in_wakes_idle_sleeping_and_stopped_agents() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::super::plugins::{Manifest, Provided};
    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use super::super::{socket, ServerConfig};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let manifest: Manifest = serde_json::from_value(json!({
        "id": "sikemux.aws",
        "name": "AWS",
        "accountMethods": ["setDefaultAccount", "signIn"]
    }))
    .unwrap();
    let fake = Box::leak(Box::new(FakeAwsPlugins {
        manifest,
        signed_in: AtomicBool::new(true),
    }));
    let config = ServerConfig {
        data_dir: Some(dir.path().to_owned()),
        plugins: Some(Provided(fake)),
        ..ServerConfig::new(std::path::PathBuf::new())
    };
    let core = Core::built(config, socket::not_listening(), 0).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();

    for (id, asleep) in [("ulti", true), ("stopped-worker", false)] {
        let draft = json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": asleep,
        });
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    }

    // Open an AWS sign-in card for sleeping @Ulti.
    let request = HarnessRequest {
        id: "1".into(),
        method: "plugins.signin".into(),
        params: json!({
            "connectors": ["aws"],
            "why": "refresh expired DatabaseAdministrator-680864288876 SSO session"
        }),
        agent_id: Some("ulti".into()),
        project: project.path.to_string_lossy().into_owned(),
    };
    let shown = tool(&core, &request).await.unwrap();
    assert_eq!(shown["shown"], json!(true));
    assert!(waiting(&core, "ulti").is_some());

    // A failed re-auth must mark the card Failed even if status still says signed in,
    // and must NOT wake @Ulti.
    let err = PluginFailure::new("sikemux.aws", FailureCategory::Auth, "SSO login cancelled");
    moved(&core, "sikemux.aws", Some(&err));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some((card, _)) = waiting(&core, "ulti") {
                if matches!(card.connectors[0].state, SignInState::Failed { .. }) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("failed sign-in should mark card failed");
    assert!(
        super::super::messages::waiting_texts(&core, "ulti").is_empty(),
        "failed sign-in must not wake agent"
    );

    // Now complete sign-in: card resolves and @Ulti gets an awaited Message (not a dropped Notice).
    fake.signed_in.store(true, Ordering::SeqCst);
    moved(&core, "sikemux.aws", None);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if waiting(&core, "ulti").is_none()
                && !super::super::messages::waiting_texts(&core, "ulti").is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("completed AWS sign-in must resolve card and queue wakeup for sleeping agent");

    let ulti_mail = super::super::messages::waiting_texts(&core, "ulti");
    assert!(
        ulti_mail.iter().any(|text| {
            text.contains("The person signed in to AWS")
                && text.contains("DatabaseAdministrator-680864288876")
        }),
        "expected AWS wakeup message for @Ulti, got: {ulti_mail:?}"
    );

    // Harness sign-in card on a stopped agent must also queue wakeup instead of failing/dropping.
    let harness_card = SignInCard {
        id: "harness-card-1".into(),
        agent_id: "stopped-worker".into(),
        name: "StoppedWorker".into(),
        why: "run Codex worker".into(),
        connectors: Vec::new(),
        harnesses: vec![SignInHarness {
            kind: "codex".into(),
            name: "Codex".into(),
            host_id: None,
            host_name: None,
            missing: false,
            state: SignInState::Waiting,
        }],
        skipped: false,
    };
    chief::put_line(
        &core,
        "stopped-worker",
        &format!("{KEY}{}", harness_card.id),
        sikemux_fold::update::sign_in_notice(harness_card),
    );
    harness_moved(&core, "codex", None, false, SignInState::SignedIn);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !super::super::messages::waiting_texts(&core, "stopped-worker").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("completed harness sign-in must queue wakeup for stopped agent");

    let worker_mail = super::super::messages::waiting_texts(&core, "stopped-worker");
    assert!(
        worker_mail
            .iter()
            .any(|text| text.contains("The person signed in to Codex")),
        "expected Codex wakeup message, got: {worker_mail:?}"
    );
}
