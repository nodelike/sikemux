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

#[tokio::test(flavor = "multi_thread")]
async fn emit_harness_card_and_harness_state_push_clear_expired_auth_and_wake_agent() {
    use std::time::Duration;

    use super::super::hosts::machine::{
        CliRoom, HarnessStateParams, HostPressure, HostStatus, PROTOCOL_GEN,
    };
    use super::super::remote::{AdmittedBy, StoredLink};
    use super::super::remote_state::RemoteParts;
    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use super::super::{socket, ServerConfig};
    use sikemux_process::sync::Locked;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let config = ServerConfig {
        data_dir: Some(dir.path().to_owned()),
        ..ServerConfig::new(std::path::PathBuf::new())
    };
    let core = Core::built(config, socket::not_listening(), 0).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();

    let draft = json!({
        "id": "lead-1",
        "provider": "claude",
        "project": project.id,
        "cwd": project.path,
        "title": "lead",
        "permissionMode": "auto",
        "asleep": true,
    });
    core.workspaces()
        .put_agent_draft(draft.as_object().cloned().unwrap())
        .unwrap();

    let nexus = StoredLink {
        id: "nexus-host-key".into(),
        name: "nexus".into(),
        platform: "macos".into(),
        kind: None,
        linked_at: 100,
        last_seen: None,
        addresses: vec!["127.0.0.1:1".into()],
    };
    core.remote().inner.locked().stored.enabled = true;
    core.remote()
        .add_link(nexus.clone(), AdmittedBy::Ticket)
        .unwrap();

    // Non-own host must be refused by emit_harness_card.
    let foreign = StoredLink {
        id: "stranger-host".into(),
        name: "stranger".into(),
        ..nexus.clone()
    };
    assert!(emit_harness_card(
        &core,
        "lead-1",
        "claude",
        Some(&foreign),
        Some(false),
        true,
        "sign back in"
    )
    .await
    .is_err());

    // Seed expired remote status for (nexus, claude), then auto-emit a reauth card.
    core.hosts().machines.record_status_at(
        nexus.id.clone(),
        HostStatus {
            protocol_gen: PROTOCOL_GEN,
            os: "macos".into(),
            arch: "arm64".into(),
            kind: None,
            cores: 8,
            memory_total: 8 << 30,
            memory_used: 4 << 30,
            disk_free: 100 << 30,
            pressure: HostPressure::default(),
            active_agents: 0,
            builds_in_use: 0,
            clis: vec![CliRoom {
                cli: "claude".into(),
                room_pct: 0,
                auth_expired: true,
                auth_verified_at: None,
            }],
            capabilities: Vec::new(),
            tools: Vec::new(),
            heaviest_agent: None,
            browser_home: false,
        },
        500,
    );
    assert!(core
        .hosts()
        .machines
        .auth_expired_at(&nexus.id, "claude")
        .is_some());

    let shown = emit_harness_card(
        &core,
        "lead-1",
        "claude",
        Some(&nexus),
        Some(false),
        true,
        "Sign back in to claude on nexus to run a worker there",
    )
    .await
    .unwrap();
    assert_eq!(shown["needsSignIn"], json!(true));
    assert_eq!(shown["shown"], json!(true));
    assert_eq!(shown["cli"], json!("claude"));
    assert_eq!(shown["host"], json!("nexus"));
    assert_eq!(shown["missing"], json!(false));
    assert_eq!(shown["reauth"], json!(true));
    let (card, _) = waiting(&core, "lead-1").expect("auto-emitted card is open");
    assert_eq!(card.harnesses.len(), 1);
    assert_eq!(card.harnesses[0].host_id.as_deref(), Some("nexus-host-key"));
    assert_eq!(card.harnesses[0].state, SignInState::Waiting);

    // Peer pushes HarnessState over iroh once sign-in finishes.
    super::super::hosts::machine::harness_state_here(
        &core,
        &nexus.id,
        HarnessStateParams {
            kind: "claude".into(),
            missing: false,
            signed_in: true,
            failed: None,
        },
    )
    .unwrap();

    // Expired flag and cached peer status clear immediately, card resolves, and lead wakes up.
    assert!(core
        .hosts()
        .machines
        .auth_expired_at(&nexus.id, "claude")
        .is_none());
    let updated = core.hosts().machines.get(&nexus.id).unwrap();
    assert!(!updated.is_cli_auth_expired("claude"));
    assert_eq!(updated.cli_room("claude"), Some(100));

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if waiting(&core, "lead-1").is_none()
                && !super::super::messages::waiting_texts(&core, "lead-1").is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("HarnessState push must resolve card and wake waiting lead");

    let mail = super::super::messages::waiting_texts(&core, "lead-1");
    assert!(
        mail.iter()
            .any(|text| text.contains("The person signed in to Claude on nexus")),
        "expected remote wakeup message, got: {mail:?}"
    );
}

#[tokio::test]
async fn sign_in_tool_reauth_forces_waiting_card_for_own_linked_host() {
    use super::super::remote::{AdmittedBy, StoredLink};
    use super::super::remote_state::RemoteParts;
    use sikemux_process::sync::Locked;

    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(
        Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .unwrap(),
    );
    let temple = StoredLink {
        id: "temple-host-key".into(),
        name: "temple".into(),
        platform: "linux".into(),
        kind: None,
        linked_at: 100,
        last_seen: None,
        addresses: vec!["127.0.0.1:1".into()],
    };
    core.remote().inner.locked().stored.enabled = true;
    core.remote().add_link(temple, AdmittedBy::Ticket).unwrap();

    // Even without an auth_expired flag, reauth: true emits an open card targeting temple.
    let request = HarnessRequest {
        id: "2".into(),
        method: "plugins.signin".into(),
        params: json!({
            "harnesses": ["claude"],
            "host": "temple",
            "reauth": true,
            "why": "refresh expired Claude OAuth on temple"
        }),
        agent_id: Some("agent-reauth".into()),
        project: String::new(),
    };
    let answer = tool(&core, &request).await.unwrap();
    assert_eq!(answer["shown"], json!(true));
    let (card, _) = waiting(&core, "agent-reauth").expect("reauth card must stay open");
    assert_eq!(card.harnesses[0].kind, "claude");
    assert_eq!(
        card.harnesses[0].host_id.as_deref(),
        Some("temple-host-key")
    );
    assert_eq!(card.harnesses[0].state, SignInState::Waiting);
}
