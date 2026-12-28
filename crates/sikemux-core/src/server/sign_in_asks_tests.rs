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
        let expected = self.manifest.id.clone();
        Box::pin(async move {
            if plugin == expected && method == "status" {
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
            add_account: false,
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
    harness_moved(&core, "codex", None, false, SignInState::SignedIn, false);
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
            shed: None,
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
            browser_headless: false,
            tailnet_id: None,
            addresses: Vec::new(),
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
            added_account: false,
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

#[tokio::test]
async fn add_account_validates_harnesses_and_emits_waiting_card_for_local_and_remote_hosts() {
    use super::super::remote::{AdmittedBy, StoredLink};
    use super::super::remote_state::RemoteParts;
    use sikemux_process::sync::Locked;

    // Even when a harness is already Ready, add_account: true keeps the initial state Waiting.
    let ready = AgentStatus::Ready { account: None };
    assert_eq!(
        initial_harness_state(Some(&ready), false, false, false),
        SignInState::SignedIn
    );
    assert_eq!(
        initial_harness_state(Some(&ready), false, false, true),
        SignInState::Waiting
    );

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

    // Missing harnesses must fail clearly.
    let no_harnesses = HarnessRequest {
        id: "add-1".into(),
        method: "plugins.signin".into(),
        params: json!({
            "connectors": ["aws"],
            "addAccount": true,
            "why": "add another account"
        }),
        agent_id: Some("agent-add-err".into()),
        project: String::new(),
    };
    let err = tool(&core, &no_harnesses).await.unwrap_err();
    assert!(err.contains("addAccount: true needs harnesses"), "{err}");

    // Single-account harness must fail clearly.
    let unsupported = HarnessRequest {
        id: "add-2".into(),
        method: "plugins.signin".into(),
        params: json!({
            "harnesses": ["opencode"],
            "addAccount": true,
            "why": "add another OpenCode account"
        }),
        agent_id: Some("agent-add-err".into()),
        project: String::new(),
    };
    let err = tool(&core, &unsupported).await.unwrap_err();
    assert!(err.contains("does not support multiple accounts"), "{err}");
    assert!(err.contains("claude"), "{err}");

    // Local multi-account harness emits an open Waiting card with add_account: true.
    let local_req = HarnessRequest {
        id: "add-3".into(),
        method: "plugins.signin".into(),
        params: json!({
            "harnesses": ["claude"],
            "addAccount": true,
            "why": "add a second Claude account for capacity"
        }),
        agent_id: Some("agent-add-local".into()),
        project: String::new(),
    };
    let answer = tool(&core, &local_req).await.unwrap();
    assert_eq!(answer["shown"], json!(true));
    let (local_card, _) = waiting(&core, "agent-add-local").expect("local add_account card open");
    assert!(local_card.all_add_account());
    assert_eq!(local_card.harnesses.len(), 1);
    assert!(local_card.harnesses[0].add_account);
    assert_eq!(local_card.harnesses[0].host_id, None);
    assert_eq!(local_card.harnesses[0].state, SignInState::Waiting);
    assert_eq!(words(&local_card), "Add account for Claude");

    // Remote own host multi-account harness emits an open Waiting card targeting temple.
    let remote_req = HarnessRequest {
        id: "add-4".into(),
        method: "plugins.signin".into(),
        params: json!({
            "harnesses": ["codex"],
            "host": "temple",
            "addAccount": true,
            "why": "add a second Codex account on temple"
        }),
        agent_id: Some("agent-add-remote".into()),
        project: String::new(),
    };
    let answer = tool(&core, &remote_req).await.unwrap();
    assert_eq!(answer["shown"], json!(true));
    let (remote_card, _) =
        waiting(&core, "agent-add-remote").expect("remote add_account card open");
    assert!(remote_card.all_add_account());
    assert!(remote_card.harnesses[0].add_account);
    assert_eq!(
        remote_card.harnesses[0].host_id.as_deref(),
        Some("temple-host-key")
    );
    assert_eq!(remote_card.harnesses[0].state, SignInState::Waiting);
    assert_eq!(words(&remote_card), "Add account for Codex on temple");
}

#[tokio::test(flavor = "multi_thread")]
async fn add_account_card_ignores_passive_ready_and_completes_on_added_account_sync() {
    use std::time::Duration;

    use super::super::hosts::machine::HarnessStateParams;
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

    for id in ["local-waiter", "remote-waiter"] {
        let draft = json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": true,
        });
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    }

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
    core.remote()
        .add_link(temple.clone(), AdmittedBy::Ticket)
        .unwrap();

    // Open a local add_account card (initially missing CLI so we also verify install clears missing
    // without completing the card when primary account is already signed in).
    let local_card = SignInCard {
        id: "add-local-1".into(),
        agent_id: "local-waiter".into(),
        name: "LocalWaiter".into(),
        why: "add another Claude account".into(),
        connectors: Vec::new(),
        harnesses: vec![SignInHarness {
            kind: "claude".into(),
            name: "Claude".into(),
            host_id: None,
            host_name: None,
            missing: true,
            add_account: true,
            state: SignInState::Waiting,
        }],
        skipped: false,
    };
    publish_card(&core, "local-waiter", local_card);

    let remote_card = SignInCard {
        id: "add-remote-1".into(),
        agent_id: "remote-waiter".into(),
        name: "RemoteWaiter".into(),
        why: "add another Codex account on temple".into(),
        connectors: Vec::new(),
        harnesses: vec![SignInHarness {
            kind: "codex".into(),
            name: "Codex".into(),
            host_id: Some(temple.id.clone()),
            host_name: Some("temple".into()),
            missing: false,
            add_account: true,
            state: SignInState::Waiting,
        }],
        skipped: false,
    };
    publish_card(&core, "remote-waiter", remote_card);

    // Passive primary-account ready / install updates MUST NOT complete add_account cards.
    harness_moved(&core, "claude", None, false, SignInState::SignedIn, false);
    sync_harness(
        &core,
        SyncSignInHarnessParams {
            kind: "claude".into(),
            host_id: None,
            missing: false,
            signed_in: true,
            added_account: false,
            failed: None,
        },
    )
    .await
    .unwrap();
    super::super::hosts::machine::harness_state_here(
        &core,
        &temple.id,
        HarnessStateParams {
            kind: "codex".into(),
            missing: false,
            signed_in: true,
            added_account: false,
            failed: None,
        },
    )
    .unwrap();
    sync_harness(
        &core,
        SyncSignInHarnessParams {
            kind: "codex".into(),
            host_id: Some(temple.id.clone()),
            missing: false,
            signed_in: true,
            added_account: false,
            failed: None,
        },
    )
    .await
    .unwrap();

    let (still_local, _) =
        waiting(&core, "local-waiter").expect("passive ready must not close local add_account");
    assert!(!still_local.harnesses[0].missing);
    assert_eq!(still_local.harnesses[0].state, SignInState::Waiting);
    assert!(super::super::messages::waiting_texts(&core, "local-waiter").is_empty());

    let (still_remote, _) =
        waiting(&core, "remote-waiter").expect("passive ready must not close remote add_account");
    assert_eq!(still_remote.harnesses[0].state, SignInState::Waiting);
    assert!(super::super::messages::waiting_texts(&core, "remote-waiter").is_empty());

    // Explicit add-account completion via sync_harness marks local card SignedIn and wakes agent.
    sync_harness(
        &core,
        SyncSignInHarnessParams {
            kind: "claude".into(),
            host_id: None,
            missing: false,
            signed_in: true,
            added_account: true,
            failed: None,
        },
    )
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if waiting(&core, "local-waiter").is_none()
                && !super::super::messages::waiting_texts(&core, "local-waiter").is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("explicit added_account sync_harness must close card and wake local agent");

    let local_mail = super::super::messages::waiting_texts(&core, "local-waiter");
    assert!(
        local_mail
            .iter()
            .any(|text| text.contains("The person added an account for Claude")),
        "expected local add-account wakeup, got: {local_mail:?}"
    );

    // Explicit add-account completion over iroh HarnessState marks remote card SignedIn and wakes agent.
    super::super::hosts::machine::harness_state_here(
        &core,
        &temple.id,
        HarnessStateParams {
            kind: "codex".into(),
            missing: false,
            signed_in: true,
            added_account: true,
            failed: None,
        },
    )
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if waiting(&core, "remote-waiter").is_none()
                && !super::super::messages::waiting_texts(&core, "remote-waiter").is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("explicit added_account HarnessState must close card and wake remote agent");

    let remote_mail = super::super::messages::waiting_texts(&core, "remote-waiter");
    assert!(
        remote_mail
            .iter()
            .any(|text| text.contains("The person added an account for Codex on temple")),
        "expected remote add-account wakeup, got: {remote_mail:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_up_prompt_keeps_sign_in_card_open_until_signed_in_or_dismissed() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::super::plugins::{Manifest, Provided};
    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use super::super::{socket, ServerConfig};
    use crate::server::chat::Origin;
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_fold::ChatEventKind;
    use sikemux_view::chat::ChatPart;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let manifest: Manifest = serde_json::from_value(json!({
        "id": "sikemux.atlassian",
        "name": "Atlassian",
        "accountMethods": ["signInWithBrowser"]
    }))
    .unwrap();
    let fake = Box::leak(Box::new(FakeAwsPlugins {
        manifest,
        signed_in: AtomicBool::new(false),
    }));
    let config = ServerConfig {
        data_dir: Some(dir.path().to_owned()),
        plugins: Some(Provided(fake)),
        ..ServerConfig::new(std::path::PathBuf::new())
    };
    let core = Core::built(config, socket::not_listening(), 0).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();

    let agent_id = "agent-atlassian";
    let draft = json!({
        "id": agent_id,
        "provider": "claude",
        "project": project.id,
        "cwd": project.path,
        "title": "Atlassian demo",
        "permissionMode": "auto",
    });
    core.workspaces()
        .put_agent_draft(draft.as_object().cloned().unwrap())
        .unwrap();

    let launch = ChatLaunch {
        agent_id: agent_id.to_owned(),
        provider: "claude".to_owned(),
        program: std::path::PathBuf::from("/nonexistent/agent"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: repo,
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: None,
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    let chat = core
        .chats()
        .insert(&core, launch, Origin::default(), None)
        .unwrap()
        .chat;
    chat.mark_ready(ChatStart {
        session_id: "ses-atlassian-1".to_owned(),
        capabilities: json!({}),
        setup: json!({}),
    });

    let visible_cards = || -> Vec<SignInCard> {
        let page = chat.feed.history(chat.feed.id(), u64::MAX, 20).unwrap();
        page.rows
            .iter()
            .flat_map(|row| {
                row.parts.iter().enumerate().filter(|(at, _)| {
                    row.fold
                        .as_ref()
                        .is_none_or(|fold| fold.shown.contains(&(*at as u64)))
                })
            })
            .filter_map(|(_, part)| match part {
                ChatPart::AgentNotice { notice, .. } => notice.sign_in.as_deref().cloned(),
                _ => None,
            })
            .collect()
    };

    // Turn 1: agent calls sign_in for Atlassian and finishes its turn.
    chat.feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "Connect Atlassian", "paths": [] }),
    );
    chat.feed.emit(ChatEventKind::TurnStarted, json!({}));
    let request = HarnessRequest {
        id: "1".into(),
        method: "plugins.signin".into(),
        params: json!({
            "connectors": ["atlassian"],
            "why": "access Jira and Confluence for the SwishX demo"
        }),
        agent_id: Some(agent_id.into()),
        project: project.path.to_string_lossy().into_owned(),
    };
    let shown = tool(&core, &request).await.unwrap();
    assert_eq!(shown["shown"], json!(true));
    chat.feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    let (initial_card, _) = waiting(&core, agent_id).expect("card must be open after tool call");
    assert!(initial_card.open());
    assert!(!initial_card.skipped);
    assert_eq!(visible_cards(), vec![initial_card.clone()]);

    // User sends a follow-up prompt before clicking Sign in.
    chief::person_wrote(&core, agent_id);
    super::super::messages::person_wrote(&core, agent_id);
    chat.feed.emit(
        ChatEventKind::Prompt,
        json!({
            "text": "This would help SwishX admins who are giving demo clients like today.",
            "paths": []
        }),
    );
    chat.feed.emit(ChatEventKind::TurnStarted, json!({}));
    chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "ses-atlassian-1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m-followup",
                "content": { "type": "text", "text": "Got it, still ready whenever you sign in." }
            }
        }),
    );
    chat.feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    // Card must remain pending and actionable in both core state and folded transcript.
    let (still_open, _) =
        waiting(&core, agent_id).expect("follow-up prompt must not cancel pending sign_in card");
    assert_eq!(still_open.id, initial_card.id);
    assert!(still_open.open());
    assert!(!still_open.skipped);
    assert_eq!(still_open.connectors[0].state, SignInState::Waiting);
    let shown_after_prompt = visible_cards();
    assert_eq!(shown_after_prompt.len(), 1);
    assert_eq!(shown_after_prompt[0].id, initial_card.id);
    assert!(!shown_after_prompt[0].skipped);
    assert_eq!(
        shown_after_prompt[0].connectors[0].state,
        SignInState::Waiting
    );

    // Clicking Sign in AFTER the follow-up prompt still completes and updates the card in place.
    fake.signed_in.store(true, Ordering::SeqCst);
    moved(&core, "sikemux.atlassian", None);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if waiting(&core, agent_id).is_none()
                && visible_cards().first().is_some_and(SignInCard::done)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("sign-in after follow-up prompt must update card in place to SignedIn");

    let shown_after_sign_in = visible_cards();
    assert_eq!(shown_after_sign_in.len(), 1);
    assert_eq!(shown_after_sign_in[0].id, initial_card.id);
    assert!(shown_after_sign_in[0].done());
    assert!(!shown_after_sign_in[0].skipped);
    assert_eq!(
        shown_after_sign_in[0].connectors[0].state,
        SignInState::SignedIn
    );

    // Explicit Dismiss still transitions a pending card to skipped ("Did not sign in to ...").
    fake.signed_in.store(false, Ordering::SeqCst);
    let second = tool(&core, &request).await.unwrap();
    assert_eq!(second["shown"], json!(true));
    let (second_card, _) = waiting(&core, agent_id).expect("second card open");
    dismiss(
        &core,
        &SignInCardParams {
            id: second_card.id.clone(),
        },
    );
    assert!(waiting(&core, agent_id).is_none());
    let dismissed = visible_cards()
        .into_iter()
        .find(|card| card.id == second_card.id)
        .expect("dismissed card stays in transcript");
    assert!(dismissed.skipped);
    assert!(!dismissed.open());
}
