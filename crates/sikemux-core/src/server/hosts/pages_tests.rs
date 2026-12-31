use super::*;
use crate::cli::protocol::HarnessRequest;
use crate::server::harness::pages::{library, read_page};
use crate::server::hosts::team::{Foreign, Role};
use crate::server::hosts::{adopt, LINK_ALPN};
use crate::server::names::Adopted;
use crate::server::remote::StoredLink;
use crate::server::serving::ServeCore;
use crate::server::ServerCore;
use sikemux_calls::harness::{PageParams, PagesParams};
use sikemux_calls::remote::AdmittedBy;
use sikemux_wire::protocol::AgentStatus;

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
        cli: "claude".into(),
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
                platform: "macos".into(),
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
    assert!(a.servers().primary().remote.link(&id_b).is_some());
    assert!(b.servers().primary().remote.link(&id_a).is_some());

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
    // Drain the link-startup `Team { agents: [] }` resync before tests seed synthetic team rows.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while a.hosts().outbox.has(&id_b) || b.hosts().outbox.has(&id_a) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "initial host link resync never flushed"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    (a, b, ep_a, ep_b, id_a, id_b)
}

async fn call_harness(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    match request.method.as_str() {
        "page.show" => crate::server::harness::pages::show_page(core, request).await,
        "page.list" => crate::server::harness::pages::list_pages(core, &request).await,
        other => Err(format!("unexpected test harness method {other}")),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_host_page_sync_list_open_and_ask() {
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
    let throne_proj = throne.workspaces().project_of(&throne_project_info.path);
    let chief_draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "agent-chief",
        "provider": "claude",
        "project": throne_project_info.id,
        "cwd": throne_project_info.path,
        "title": "Chief",
        "permissionMode": "auto",
    }))
    .expect("chief draft");
    throne
        .workspaces()
        .put_agent_draft(chief_draft)
        .expect("chief agent");
    let temple_proj = temple.workspaces().project_of(temple_proj_dir.path());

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
        "agent-okkotsu",
        &temple_host,
        "Okkotsu",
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
        ["agent-okkotsu".to_owned()].into(),
    );
    temple.names().adopt(
        Adopted {
            agent_id: "agent-okkotsu",
            name: "Okkotsu",
            project: temple_proj.clone(),
            parent: Some("agent-chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        ["agent-okkotsu".to_owned()].into(),
    );

    // 1. Remote worker @Okkotsu on temple publishes an HTML artifact with a local PNG asset.
    let png: [u8; 67] = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
    ];
    fs::write(temple_proj_dir.path().join("dot.png"), png).unwrap();
    let worker_html = temple_proj_dir.path().join("mockup.html");
    fs::write(
        &worker_html,
        "<!doctype html><html><body><h1>Temple Mockup</h1><img src=\"dot.png\"></body></html>",
    )
    .unwrap();

    let shown = call_harness(
        &temple,
        HarnessRequest {
            id: "t1".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-okkotsu".into()),
            method: "page.show".into(),
            params: json!({
                "path": worker_html.to_string_lossy(),
                "title": "Temple Mockup",
            }),
        },
    )
    .await
    .expect("worker page_show on temple");
    let worker_page_id = shown["page"]["id"].as_str().expect("page id").to_owned();

    // Lead on throne immediately sees the synced page in page_list, page_show(id:),
    // ask(page:), read_page, and session library.
    let listed = call_harness(
        &throne,
        HarnessRequest {
            id: "l1".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "page.list".into(),
            params: json!({}),
        },
    )
    .await
    .expect("chief page_list on throne");
    let pages = listed["pages"].as_array().expect("pages array");
    assert!(
        pages.iter().any(|p| p["id"] == worker_page_id),
        "lead page_list missing remote worker page: {pages:?}"
    );

    let reopened = call_harness(
        &throne,
        HarnessRequest {
            id: "l2".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "page.show".into(),
            params: json!({ "id": worker_page_id }),
        },
    )
    .await
    .expect("chief page_show(id:) on throne");
    assert_eq!(reopened["page"]["id"], worker_page_id);

    let asked = crate::server::questions::ask(
        &throne,
        &HarnessRequest {
            id: "l3".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "agent.ask".into(),
            params: json!({
                "question": "Pick a layout from the mockup?",
                "page": worker_page_id,
            }),
        },
    )
    .await
    .expect("chief ask(page:) on throne");
    let note = asked["note"].as_str().unwrap_or_default();
    assert!(
        !note.contains("leaves off"),
        "ask dropped remote page: {note}"
    );
    let call_id = asked["questionId"].as_str().expect("question id");
    crate::server::questions::settle(&throne);
    let open_q = crate::server::person_calls::shown(&throne)
        .into_iter()
        .find(|q| q.id == call_id)
        .expect("open question");
    assert_eq!(
        open_q.page.as_ref().map(|p| p.id.as_str()),
        Some(worker_page_id.as_str())
    );

    let read = read_page(&throne, PageParams::new(&worker_page_id))
        .await
        .expect("read synced page on throne");
    assert!(read.html.contains("Temple Mockup"));
    assert!(
        read.html.contains("data:image/png;base64,"),
        "inlined asset missing after cross-host sync"
    );

    let session_lib = library(
        &throne,
        PagesParams {
            project: String::new(),
            agent: Some("agent-chief".into()),
            words: String::new(),
        },
    )
    .await
    .expect("chief session library");
    assert!(
        session_lib.iter().any(|p| p.id == worker_page_id),
        "session library missing foreign worker page"
    );

    // 2. Prior page created on throne is visible to @Okkotsu on temple via page_list
    //    and fetched transparently on demand via page_show(id:).
    let chief_html = throne_proj_dir.path().join("brief.html");
    fs::write(
        &chief_html,
        "<!doctype html><html><body><h1>Chief Brief</h1></body></html>",
    )
    .unwrap();
    let chief_shown = call_harness(
        &throne,
        HarnessRequest {
            id: "l4".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "page.show".into(),
            params: json!({
                "path": chief_html.to_string_lossy(),
                "title": "Chief Brief",
            }),
        },
    )
    .await
    .expect("chief page_show on throne");
    let chief_page_id = chief_shown["page"]["id"].as_str().expect("id").to_owned();
    assert!(
        crate::pages::page_file(
            &temple_data.path().join(crate::pages::FOLDER),
            &chief_page_id
        )
        .is_none(),
        "temple should not already have chief's page before pull"
    );

    let worker_list = call_harness(
        &temple,
        HarnessRequest {
            id: "t2".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-okkotsu".into()),
            method: "page.list".into(),
            params: json!({}),
        },
    )
    .await
    .expect("worker page_list on temple");
    let worker_pages = worker_list["pages"].as_array().expect("pages array");
    assert!(
        worker_pages.iter().any(|p| p["id"] == chief_page_id),
        "remote worker page_list missing lead host project page: {worker_pages:?}"
    );

    let pulled_open = call_harness(
        &temple,
        HarnessRequest {
            id: "t3".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-okkotsu".into()),
            method: "page.show".into(),
            params: json!({ "id": chief_page_id }),
        },
    )
    .await
    .expect("worker page_show(id:) fetches chief page on demand");
    assert_eq!(pulled_open["page"]["id"], chief_page_id);
    let temple_read = read_page(&temple, PageParams::new(&chief_page_id))
        .await
        .expect("read pulled page on temple");
    assert!(temple_read.html.contains("Chief Brief"));

    // 3. On-demand ask(page:) pull when a page only exists on the remote host (e.g. missed push).
    let unpushed_html = temple_proj_dir.path().join("late.html");
    fs::write(
        &unpushed_html,
        "<!doctype html><html><body><h1>Late Page</h1></body></html>",
    )
    .unwrap();
    let late_ref = crate::pages::publish(
        &temple_data.path().join(crate::pages::FOLDER),
        &unpushed_html,
        "Late Page",
    )
    .expect("local publish on temple");
    temple
        .harness()
        .page_index
        .add(&page_index::Shown {
            id: late_ref.id.clone(),
            title: late_ref.title.clone(),
            project: temple_proj.clone(),
            agent: "agent-okkotsu".into(),
            name: "Okkotsu".into(),
            ask: None,
        })
        .expect("index late page");
    assert!(
        crate::pages::page_file(&throne_data.path().join(crate::pages::FOLDER), &late_ref.id)
            .is_none()
    );
    let asked_late = crate::server::questions::ask(
        &throne,
        &HarnessRequest {
            id: "l5".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "agent.ask".into(),
            params: json!({
                "question": "Review late artifact?",
                "page": late_ref.id,
            }),
        },
    )
    .await
    .expect("chief ask(page:) pulls missing page on demand");
    assert!(
        !asked_late["note"]
            .as_str()
            .unwrap_or_default()
            .contains("leaves off"),
        "ask failed to pull missing page: {asked_late:?}"
    );
    let late_call_id = asked_late["questionId"].as_str().expect("late question id");
    crate::server::questions::settle(&throne);
    let late_q = crate::server::person_calls::shown(&throne)
        .into_iter()
        .find(|q| q.id == late_call_id)
        .expect("late open question");
    assert_eq!(
        late_q.page.as_ref().map(|p| p.id.as_str()),
        Some(late_ref.id.as_str())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_page_show_id_overwrite_syncs_html_mermaid_metadata_and_clears_stale_artifacts() {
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
    let throne_proj = throne.workspaces().project_of(&throne_project_info.path);
    let temple_proj = temple.workspaces().project_of(temple_proj_dir.path());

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
    for (id, name) in [("agent-okkotsu", "Okkotsu"), ("agent-vash", "Vash")] {
        throne.hosts().team.add(foreign(
            id,
            &temple_host,
            name,
            &throne_proj,
            Role::Worker,
            Some("agent-chief"),
        ));
    }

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
        ["agent-okkotsu".to_owned(), "agent-vash".to_owned()].into(),
    );
    for (id, name) in [("agent-okkotsu", "Okkotsu"), ("agent-vash", "Vash")] {
        temple.names().adopt(
            Adopted {
                agent_id: id,
                name,
                project: temple_proj.clone(),
                parent: Some("agent-chief"),
                provider: "antigravity",
                reports: true,
                task: None,
            },
            [id.to_owned()].into(),
        );
    }

    // 1. Worker @Okkotsu on temple publishes a Markdown flowchart.
    let md_v1 = temple_proj_dir.path().join("fernhill.md");
    fs::write(
        &md_v1,
        r#"# Fernhill Workflow & Group Approvals

```mermaid
flowchart LR
    Req["Anyone or Columbus"] --> Work["@Chief + Subagents (Research / Prototypes / Build + Test)"]
    Work --> Gate["Group Ask (@Product or @Engineering, quorum=1)"]
    Gate -->|"1st Yes settles all"| Work
    Gate -->|"Later"| Park["Park (Backlog)"]
    Gate -.->|"30m idle"| SLA["Teams/Slack Nudge"]
    Gate -.->|"cc"| FYI["Quiet FYI Card"]
    Work -.->|"Done + Proof"| Done["Requester Ping"]
```
"#,
    )
    .unwrap();
    let shown = call_harness(
        &temple,
        HarnessRequest {
            id: "ov1".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-okkotsu".into()),
            method: "page.show".into(),
            params: json!({
                "path": md_v1.to_string_lossy(),
                "title": "Fernhill Workflow & Group Approvals",
            }),
        },
    )
    .await
    .expect("initial md page_show on temple");
    let page_id = shown["page"]["id"].as_str().expect("page id").to_owned();

    let throne_v1 = read_page(&throne, PageParams::new(&page_id))
        .await
        .expect("throne reads initial synced md page");
    assert!(throne_v1.html.contains("<svg "), "mermaid must render SVG");
    assert!(!throne_v1
        .html
        .contains("<figcaption>Mermaid diagram</figcaption>"));
    assert!(!throne_v1
        .html
        .contains("<pre><code class=\"language-mermaid\">"));
    let initial_shown_at = throne_v1.page.as_ref().expect("meta").shown_at;

    // Seed a stale thumbnail and stale media file on throne to confirm overwrite cleans both.
    let throne_pages = throne_data.path().join(crate::pages::FOLDER);
    let stale_jpg = throne_pages.join(format!("{page_id}.jpg"));
    let stale_media_dir = crate::pages::media_folder(&throne_pages, &page_id);
    fs::write(&stale_jpg, b"stale-jpeg").unwrap();
    fs::create_dir_all(&stale_media_dir).unwrap();
    fs::write(stale_media_dir.join("0-stale.mp4"), b"stale-video").unwrap();

    // Subscribe to throne's Topic::Pages notice so we confirm the updated page id is broadcast.
    let (client, mut frames) =
        crate::server::connection::ClientConn::inside(&throne, crate::server::access::Peer::App);
    throne.register_client(client);
    let changes_task = tokio::spawn(crate::server::changed::serve(throne.clone()));

    tokio::time::sleep(Duration::from_millis(5)).await;

    // 2. A second worker @Vash on temple overwrites the existing page id using a new HTML path.
    let fixed_html = temple_proj_dir.path().join("fernhill-fixed.html");
    fs::write(
        &fixed_html,
        "<!doctype html><html><body><h1>Fernhill Fixed</h1><svg id=\"custom-flow\"><text>Requester Ping</text></svg></body></html>",
    )
    .unwrap();
    let updated = call_harness(
        &temple,
        HarnessRequest {
            id: "ov2".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-vash".into()),
            method: "page.show".into(),
            params: json!({
                "id": page_id,
                "path": fixed_html.to_string_lossy(),
                "title": "Fernhill Workflow Updated",
            }),
        },
    )
    .await
    .expect("remote overwrite page_show(id:, path:) on temple");
    assert_eq!(updated["page"]["id"].as_str(), Some(page_id.as_str()));
    assert_eq!(
        updated["page"]["title"].as_str(),
        Some("Fernhill Workflow Updated")
    );

    let throne_v2 = read_page(&throne, PageParams::new(&page_id))
        .await
        .expect("throne reads overwritten page");
    assert!(
        throne_v2.html.contains("Fernhill Fixed") && throne_v2.html.contains("id=\"custom-flow\""),
        "throne stayed stale after remote page_show(id:, path:): {}",
        throne_v2.html
    );
    assert!(
        !stale_jpg.exists(),
        "stale thumbnail must be removed when headless remote overwrite has no picture"
    );
    assert!(
        !stale_media_dir.exists(),
        "stale media folder must be cleared on overwrite"
    );
    let meta_v2 = throne_v2.page.expect("updated metadata on throne");
    assert_eq!(meta_v2.title, "Fernhill Workflow Updated");
    assert_eq!(meta_v2.agent_id, "agent-okkotsu");
    assert!(meta_v2.shown_at >= initial_shown_at);

    // Wait briefly for coalesced Changed(Topic::Pages) notice carrying the overwritten page id.
    let mut saw_page_id_notice = false;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while let Ok(Some(frame)) = tokio::time::timeout_at(deadline, frames.recv()).await {
        if frame.get(4) != Some(&(sikemux_wire::protocol::FrameKind::Control as u8)) {
            continue;
        }
        if let Ok(sikemux_wire::protocol::ServerMessage::Event {
            event:
                sikemux_wire::protocol::Event::Changed {
                    topic,
                    paths: Some(paths),
                    ..
                },
        }) = serde_json::from_slice(&frame[5..])
        {
            if topic == Topic::Pages.to_json() && paths.iter().any(|p| p == &page_id) {
                saw_page_id_notice = true;
                break;
            }
        }
    }
    changes_task.abort();
    assert!(
        saw_page_id_notice,
        "throne must emit Changed(Topic::Pages, paths=[page_id]) so open tabs reload"
    );

    // 3. Editing the stored .source in place and calling page_show(id:) without path also syncs.
    fs::write(
        &fixed_html,
        "<!doctype html><html><body><h1>Fernhill Refreshed In Place</h1></body></html>",
    )
    .unwrap();
    call_harness(
        &temple,
        HarnessRequest {
            id: "ov3".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-vash".into()),
            method: "page.show".into(),
            params: json!({ "id": page_id }),
        },
    )
    .await
    .expect("refresh page_show(id:) on temple");
    let throne_v3 = read_page(&throne, PageParams::new(&page_id))
        .await
        .expect("throne reads refreshed page");
    assert!(throne_v3.html.contains("Fernhill Refreshed In Place"));

    // 4. Lead @Chief on throne overwriting a worker-owned page syncs back to temple.
    let chief_fix = throne_proj_dir.path().join("chief-fix.html");
    fs::write(
        &chief_fix,
        "<!doctype html><html><body><h1>Chief Overwrite</h1></body></html>",
    )
    .unwrap();
    call_harness(
        &throne,
        HarnessRequest {
            id: "ov4".into(),
            project: throne_proj.clone(),
            agent_id: Some("agent-chief".into()),
            method: "page.show".into(),
            params: json!({
                "id": page_id,
                "path": chief_fix.to_string_lossy(),
            }),
        },
    )
    .await
    .expect("chief overwrite on throne");
    let temple_v4 = read_page(&temple, PageParams::new(&page_id))
        .await
        .expect("temple reads chief overwrite");
    assert!(temple_v4.html.contains("Chief Overwrite"));

    // Both hosts must preserve the full 4-version history (v1..v4) locally.
    let throne_versions = crate::server::harness::pages::page_versions(
        &throne,
        sikemux_calls::harness::PageVersionsParams {
            id: page_id.clone(),
        },
    )
    .await
    .expect("throne versions");
    assert_eq!(throne_versions.latest_id, page_id);
    assert_eq!(throne_versions.versions.len(), 4);
    let temple_versions = crate::server::harness::pages::page_versions(
        &temple,
        sikemux_calls::harness::PageVersionsParams {
            id: page_id.clone(),
        },
    )
    .await
    .expect("temple versions");
    assert_eq!(temple_versions.latest_id, page_id);
    assert_eq!(temple_versions.versions.len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn library_federates_unpushed_remote_pages_normalizes_project_and_merges_cross_host_versions()
{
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
    let throne_proj = throne.workspaces().project_of(&throne_project_info.path);
    let temple_project_info = crate::server::workspace::add_project(
        &temple,
        <crate::server::workspace::AddProjectParams as crate::server::workspace::AddProjectParamsExt>::at(
            temple_proj_dir.path().to_owned(),
        ),
    )
    .await
    .expect("temple project");
    let temple_proj = temple.workspaces().project_of(&temple_project_info.path);

    let chief_draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "agent-chief",
        "provider": "claude",
        "project": throne_project_info.id,
        "cwd": throne_project_info.path,
        "title": "Chief",
        "permissionMode": "auto",
    }))
    .unwrap();
    throne
        .workspaces()
        .put_agent_draft(chief_draft)
        .expect("chief");
    throne.names().adopt(
        Adopted {
            agent_id: "agent-chief",
            name: "Chief",
            project: throne_proj.clone(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        },
        ["agent-chief".to_owned()].into(),
    );

    // Register a remote worker on temple, then close it on throne so only closed lineage remains.
    throne.hosts().team.add(foreign(
        "agent-risotto",
        &temple_host,
        "Risotto",
        &throne_proj,
        Role::Worker,
        Some("agent-chief"),
    ));
    let _ = throne.hosts().team.close("agent-risotto");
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
            provider: "claude",
            reports: true,
            task: None,
        },
        ["agent-risotto".to_owned()].into(),
    );
    temple.names().adopt(
        Adopted {
            agent_id: "agent-risotto",
            name: "Risotto",
            project: temple_proj.clone(),
            parent: Some("agent-chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        ["agent-risotto".to_owned()].into(),
    );

    // Publish an artifact ONLY on temple (simulating missed push sync).
    let remote_html = temple_proj_dir.path().join("enterprise.html");
    fs::write(
        &remote_html,
        "<!doctype html><html><body><h1>Enterprise Architecture</h1></body></html>",
    )
    .unwrap();
    let remote_ref = crate::pages::publish(
        &temple_data.path().join(crate::pages::FOLDER),
        &remote_html,
        "Enterprise Architecture",
    )
    .expect("publish on temple");
    temple
        .harness()
        .page_index
        .add(&page_index::Shown {
            id: remote_ref.id.clone(),
            title: remote_ref.title.clone(),
            project: temple_proj.clone(),
            agent: "agent-risotto".into(),
            name: "Risotto".into(),
            ask: None,
        })
        .expect("index on temple");

    // 1. Desktop/mobile library() for project must federate the unpushed remote page and normalize project path.
    let project_pages = library(
        &throne,
        PagesParams {
            project: throne_proj.clone(),
            words: String::new(),
            agent: None,
        },
    )
    .await
    .expect("library project");
    let found_remote = project_pages
        .iter()
        .find(|p| p.id == remote_ref.id)
        .expect("library() must include unpushed remote artifact");
    assert_eq!(
        found_remote.project, throne_proj,
        "federated remote page project must be normalized to local project path"
    );

    // 2. Session library() for @Chief must still find closed remote worker's unpushed artifact.
    let session_pages = library(
        &throne,
        PagesParams {
            project: String::new(),
            words: String::new(),
            agent: Some("agent-chief".into()),
        },
    )
    .await
    .expect("library session");
    assert!(
        session_pages.iter().any(|p| p.id == remote_ref.id),
        "session library() must include closed remote worker artifact: {session_pages:?}"
    );

    // 3. Pinning a federated remote artifact not yet cached locally fetches and pins it cleanly.
    crate::server::harness::pages::pin_page(
        &throne,
        sikemux_calls::harness::PinPageParams {
            id: remote_ref.id.clone(),
            pinned: true,
        },
    )
    .await
    .expect("pin remote page");
    assert!(
        crate::pages::page_file(
            &throne_data.path().join(crate::pages::FOLDER),
            &remote_ref.id
        )
        .is_some(),
        "pin_page should cache remote artifact locally"
    );

    // 4. Cross-host same-title versions: v1 on throne, v2 (unpushed) on temple -> library merges as v2 of 2,
    // and page_versions returns both snapshots.
    let v1_html = throne_proj_dir.path().join("loop-v1.html");
    fs::write(&v1_html, "<h1>Loop v1</h1>").unwrap();
    let v1 = crate::pages::publish(
        &throne_data.path().join(crate::pages::FOLDER),
        &v1_html,
        "Delivery Loop",
    )
    .unwrap();
    throne
        .harness()
        .page_index
        .add(&page_index::Shown {
            id: v1.id.clone(),
            title: "Delivery Loop".into(),
            project: throne_proj.clone(),
            agent: "agent-entoma".into(),
            name: "Entoma".into(),
            ask: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let v2_html = temple_proj_dir.path().join("loop-v2.html");
    fs::write(&v2_html, "<h1>Loop v2</h1>").unwrap();
    let v2 = crate::pages::publish(
        &temple_data.path().join(crate::pages::FOLDER),
        &v2_html,
        "Delivery Loop",
    )
    .unwrap();
    temple
        .harness()
        .page_index
        .add(&page_index::Shown {
            id: v2.id.clone(),
            title: "Delivery Loop".into(),
            project: temple_proj.clone(),
            agent: "agent-aomine".into(),
            name: "Aomine".into(),
            ask: None,
        })
        .unwrap();

    let merged = library(
        &throne,
        PagesParams {
            project: throne_proj.clone(),
            words: "Delivery".into(),
            agent: None,
        },
    )
    .await
    .expect("merged library");
    assert_eq!(
        merged.len(),
        1,
        "same title across hosts must collapse into one group"
    );
    assert_eq!(merged[0].id, v2.id);
    assert_eq!(merged[0].versions, 2);

    let all_versions = crate::server::harness::pages::page_versions(
        &throne,
        sikemux_calls::harness::PageVersionsParams { id: v1.id.clone() },
    )
    .await
    .expect("cross-host page_versions");
    assert_eq!(all_versions.latest_id, v2.id);
    assert_eq!(all_versions.versions.len(), 2);
    assert_eq!(all_versions.versions[0].id, v2.id);
    assert_eq!(all_versions.versions[1].id, v1.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_host_ui_share_and_remote_agent_share_use_one_canonical_link() {
    use sikemux_calls::harness::SharePageParams;
    use sikemux_process::sync::Locked;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let stored: Arc<std::sync::Mutex<HashMap<String, String>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_base = format!("http://{}", listener.local_addr().unwrap());
    let stored_srv = stored.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let stored = stored_srv.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                if stream.read_line(&mut first).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let lower = line.trim().to_ascii_lowercase();
                    if lower.is_empty() {
                        break;
                    }
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                if length > 0 {
                    let _ = stream.read_exact(&mut body).await;
                }
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let link_id = path.strip_prefix("/v1/pages/").unwrap_or("").to_owned();
                let answer = if method == "PUT" {
                    stored
                        .locked()
                        .insert(link_id.clone(), String::from_utf8(body).unwrap());
                    json!({ "id": link_id, "expiresAt": 0, "views": 0 }).to_string()
                } else {
                    "{}".to_owned()
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });

    let throne_data = tempfile::tempdir().unwrap();
    let temple_data = tempfile::tempdir().unwrap();
    let temple_proj_dir = tempfile::tempdir().unwrap();
    let (throne, temple, _ep_a, _ep_b, throne_host, temple_host) =
        link_cores(throne_data.path(), "throne", temple_data.path(), "temple").await;
    throne
        .servers()
        .primary()
        .remote
        .set_accounts_api(&api_base);
    temple
        .servers()
        .primary()
        .remote
        .set_accounts_api(&api_base);

    let temple_proj = temple.workspaces().project_of(temple_proj_dir.path());
    throne.hosts().team.add(foreign(
        "agent-worker",
        &temple_host,
        "Worker",
        "/throne/proj",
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
            agent_id: "agent-worker",
            name: "Worker",
            project: temple_proj.clone(),
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: None,
        },
        ["agent-worker".to_owned()].into(),
    );

    let html_path = temple_proj_dir.path().join("deck.html");
    fs::write(
        &html_path,
        "<!doctype html><body><p>v1 cross-host</p></body>",
    )
    .unwrap();
    let shown = call_harness(
        &temple,
        HarnessRequest {
            id: "s1".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-worker".into()),
            method: "page.show".into(),
            params: json!({
                "path": html_path.to_string_lossy(),
                "title": "Cross Host Deck",
            }),
        },
    )
    .await
    .unwrap();
    let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

    // UI on throne creates the public link — must sync canonically back to temple.
    let ui_share = crate::server::harness::pages::share_page(
        &throne,
        SharePageParams {
            id: page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let rest = ui_share.url.rsplit("/p/").next().unwrap();
    let (link_id, key) = rest.split_once('#').unwrap();

    // Temple's page_list(id:) immediately sees the throne UI share (no split).
    let temple_listed = call_harness(
        &temple,
        HarnessRequest {
            id: "l1".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-worker".into()),
            method: "page.list".into(),
            params: json!({ "id": page_id }),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        temple_listed["page"]["shared"]["url"].as_str(),
        Some(ui_share.url.as_str())
    );

    // Even if temple lost its local share record (e.g. offline when throne shared), explicit
    // page_share(id:, shareId:) resolves the key from throne and updates link_id in place.
    temple.harness().page_index.drop_share(link_id).unwrap();
    fs::write(
        &html_path,
        "<!doctype html><body><p>v2 cross-host</p></body>",
    )
    .unwrap();
    call_harness(
        &temple,
        HarnessRequest {
            id: "s2".into(),
            project: temple_proj.clone(),
            agent_id: Some("agent-worker".into()),
            method: "page.show".into(),
            params: json!({ "id": page_id }),
        },
    )
    .await
    .unwrap();

    let updated = crate::server::harness::pages::share_page(
        &temple,
        SharePageParams {
            id: page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: Some(link_id.to_owned()),
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.url, ui_share.url);
    assert_eq!(stored.locked().len(), 1);
    let sealed = stored.locked().get(link_id).cloned().unwrap();
    let plain = crate::server::share::page::open_sealed(link_id, key, &sealed).unwrap();
    let payload: Value = serde_json::from_slice(&plain).unwrap();
    assert!(payload["html"].as_str().unwrap().contains("v2 cross-host"));
}
