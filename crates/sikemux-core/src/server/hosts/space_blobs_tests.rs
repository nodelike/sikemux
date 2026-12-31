use std::fs;
use std::path::Path;

use serde_json::json;
use sikemux_calls::remote::AdmittedBy;
use sikemux_wire::protocol::AgentStatus;

use super::*;
use crate::cli::protocol::HarnessRequest;
use crate::server::hosts::team::{Foreign, Role};
use crate::server::hosts::{adopt, LINK_ALPN};
use crate::server::names::Adopted;
use crate::server::remote::StoredLink;
use crate::server::space;
use crate::server::ServerCore;

fn foreign(
    agent_id: &str,
    host: &str,
    name: &str,
    project: &str,
    role: Role,
    parent: Option<&str>,
) -> Foreign {
    Foreign {
        agent_id: agent_id.into(),
        host: host.into(),
        name: name.into(),
        cli: "antigravity".into(),
        project: project.into(),
        parent: parent.map(str::to_owned),
        role,
        status: AgentStatus::Working,
        said: None,
        active_at: None,
        last_heard: None,
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
        permission_mode: None,
    }
}

fn remote_core(dir: &Path, secret: &iroh::SecretKey) -> Arc<Core> {
    use sikemux_process::sync::Locked;
    let core = Core::new(Default::default(), Some(dir)).expect("core");
    {
        let primary = core.servers().primary();
        let mut inner = primary.remote.inner.locked();
        inner.direct_only = true;
        inner.secret = Some(secret.clone());
        inner.stored.owner = Some("user_2test".into());
        inner.stored.enabled = true;
    }
    core
}

async fn link_cores(
    a_dir: &Path,
    a_name: &str,
    b_dir: &Path,
    b_name: &str,
) -> (
    Arc<Core>,
    Arc<Core>,
    iroh::Endpoint,
    iroh::Endpoint,
    String,
    String,
) {
    let ep_a = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("endpoint a");
    let ep_b = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("endpoint b");
    let a = remote_core(a_dir, ep_a.secret_key());
    let b = remote_core(b_dir, ep_b.secret_key());
    let id_a = ep_a.id().to_string();
    let id_b = ep_b.id().to_string();
    a.servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_b.clone(),
                name: b_name.into(),
                platform: "linux".into(),
                kind: None,
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link b on a");
    b.servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_a.clone(),
                name: a_name.into(),
                platform: "macos".into(),
                kind: None,
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link a on b");

    let addr_a = ep_a.addr();
    let accept = tokio::spawn({
        let ep_a = ep_a.clone();
        async move {
            ep_a.accept()
                .await
                .expect("incoming")
                .await
                .expect("conn a")
        }
    });
    let conn_b = ep_b.connect(addr_a, LINK_ALPN).await.expect("conn b");
    let conn_a = accept.await.expect("join accept");
    adopt(&a, &id_b, conn_a);
    adopt(&b, &id_a, conn_b);
    (a, b, ep_a, ep_b, id_a, id_b)
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_host_space_blob_push_and_pull_on_miss() {
    let throne_data = tempfile::tempdir().unwrap();
    let temple_data = tempfile::tempdir().unwrap();
    let throne_proj_dir = tempfile::tempdir().unwrap();
    let temple_proj_dir = tempfile::tempdir().unwrap();

    let (throne, temple, _ep_a, _ep_b, throne_host, temple_host) =
        link_cores(throne_data.path(), "throne", temple_data.path(), "temple").await;

    let throne_project_info = crate::server::workspace::add_project(
        &throne,
        <crate::server::workspace::AddProjectParams as crate::server::workspace::AddProjectParamsExt>::at(
            throne_proj_dir.path().to_owned(),
        ),
    )
    .await
    .expect("throne project");
    let temple_project_info = crate::server::workspace::add_project(
        &temple,
        <crate::server::workspace::AddProjectParams as crate::server::workspace::AddProjectParamsExt>::at(
            temple_proj_dir.path().to_owned(),
        ),
    )
    .await
    .expect("temple project");
    let throne_proj = throne.workspaces().project_of(&throne_project_info.path);
    let temple_proj = temple.workspaces().project_of(&temple_project_info.path);

    throne.names().adopt(
        Adopted {
            agent_id: "agent-chief",
            name: "Chief",
            project: throne_proj.clone(),
            parent: None,
            provider: "antigravity",
            reports: false,
            task: None,
        },
        ["agent-chief".to_owned()].into(),
    );
    throne.hosts().team.add(foreign(
        "agent-osaragi",
        &temple_host,
        "Osaragi",
        &throne_proj,
        Role::Worker,
        Some("agent-chief"),
    ));

    temple.hosts().team.add(foreign(
        "agent-chief",
        &throne_host,
        "Chief",
        &temple_proj,
        Role::Lead,
        None,
    ));
    temple.names().adopt(
        Adopted {
            agent_id: "agent-chief",
            name: "Chief",
            project: temple_proj.clone(),
            parent: None,
            provider: "antigravity",
            reports: true,
            task: None,
        },
        ["agent-osaragi".to_owned()].into(),
    );
    temple.names().adopt(
        Adopted {
            agent_id: "agent-osaragi",
            name: "Osaragi",
            project: temple_proj.clone(),
            parent: Some("agent-chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        ["agent-osaragi".to_owned()].into(),
    );

    // 1. Live incident regression: remote worker @Osaragi on temple puts a binary .pptx blob
    // (> MAX_INLINE_BYTES). Eager push copies it to lead host throne, and @Chief reads it back
    // with a valid local path containing the exact bytes.
    let mut pptx_bytes = vec![0x50, 0x4B, 0x03, 0x04];
    pptx_bytes.resize(blobs::MAX_INLINE_BYTES + 4096, 0xAB);
    let pptx_path = temple_proj_dir
        .path()
        .join("Fast-Throughput-Workflow-Draft.pptx");
    fs::write(&pptx_path, &pptx_bytes).unwrap();

    let put_res = space::tool(
        &temple,
        &HarnessRequest {
            id: "put-pptx".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-osaragi".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_put",
                "path": pptx_path.to_string_lossy(),
                "name": "Fast-Throughput-Workflow-Draft.pptx",
            }),
        },
    )
    .await
    .expect("worker blob_put on temple");
    let pptx_id = put_res["id"].as_str().expect("blob id").to_owned();
    assert!(
        throne.space().blobs().has(&pptx_id),
        "eager sync should push worker blob to lead host throne"
    );

    let got_pptx = space::tool(
        &throne,
        &HarnessRequest {
            id: "get-pptx".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_get",
                "id": pptx_id,
            }),
        },
    )
    .await
    .expect("lead blob_get on throne");
    assert_eq!(got_pptx["bytes"], pptx_bytes.len());
    assert_eq!(got_pptx["truncated"], true);
    let throne_blob_path = got_pptx["path"]
        .as_str()
        .expect("large blob_get should return local path");
    assert_eq!(fs::read(throne_blob_path).unwrap(), pptx_bytes);

    // 2. Pull-on-miss from temple -> throne for an un-led agent (no eager push target).
    let peer_put = space::tool(
        &temple,
        &HarnessRequest {
            id: "put-peer".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-standalone".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_put",
                "scope": "personal",
                "name": "notes.txt",
                "content": "pulled on demand from temple",
            }),
        },
    )
    .await
    .expect("standalone blob_put on temple");
    let peer_id = peer_put["id"].as_str().expect("peer blob id").to_owned();
    assert!(
        !throne.space().blobs().has(&peer_id),
        "standalone put has no lead target so throne should fetch on miss"
    );

    let got_peer = space::tool(
        &throne,
        &HarnessRequest {
            id: "get-peer".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_get",
                "id": peer_id,
            }),
        },
    )
    .await
    .expect("throne pull-on-miss blob_get");
    assert_eq!(got_peer["text"], "pulled on demand from temple");
    assert!(throne.space().blobs().has(&peer_id));

    // 3. Reverse direction pull-on-miss: lead puts on throne -> worker reads on temple.
    let lead_put = space::tool(
        &throne,
        &HarnessRequest {
            id: "put-lead".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_put",
                "name": "brief.txt",
                "content": "from chief on throne",
            }),
        },
    )
    .await
    .expect("lead blob_put on throne");
    let lead_id = lead_put["id"].as_str().expect("lead blob id").to_owned();
    assert!(!temple.space().blobs().has(&lead_id));

    let got_lead = space::tool(
        &temple,
        &HarnessRequest {
            id: "get-lead".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-osaragi".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_get",
                "id": lead_id,
            }),
        },
    )
    .await
    .expect("worker pull-on-miss blob_get on temple");
    assert_eq!(got_lead["text"], "from chief on throne");
    assert!(temple.space().blobs().has(&lead_id));

    // 4. Unknown blob id still returns not found cleanly across linked hosts.
    let missing_id = "0".repeat(64);
    let missing = space::tool(
        &throne,
        &HarnessRequest {
            id: "get-missing".into(),
            project: throne_proj,
            agent_id: Some("agent-chief".into()),
            method: "space.call".into(),
            params: json!({
                "action": "blob_get",
                "id": missing_id,
            }),
        },
    )
    .await;
    assert!(missing.is_err());
}

#[test]
fn put_verified_file_rejects_hash_mismatch_without_leaving_blob() {
    let dir = tempfile::tempdir().unwrap();
    let pool = blobs::BlobPool::new(Some(dir.path()));
    let src = dir.path().join("payload.bin");
    fs::write(&src, b"actual bytes").unwrap();

    let wrong_id = "a".repeat(64);
    let err = pool
        .put_verified_file(&wrong_id, &src)
        .expect_err("hash mismatch should fail");
    assert!(err.contains("hash mismatch"), "unexpected error: {err}");
    assert!(!pool.has(&wrong_id));

    let right_id = blobs::sha256_hex(b"actual bytes");
    let stored = pool
        .put_verified_file(&right_id, &src)
        .expect("matching hash should store");
    assert_eq!(fs::read(stored).unwrap(), b"actual bytes");
}
