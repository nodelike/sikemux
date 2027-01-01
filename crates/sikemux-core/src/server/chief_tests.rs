use super::{can_start_key, hosts_key, week_before};

#[test]
fn can_start_key_ignores_stale_and_volatile_room_tags_but_tracks_catalog_changes() {
    let fresh = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan; left: acct 1: Ultra: 7d 80%): default (Opus 5.5)\n- antigravity (plan; left: 5h 100%, 7d 90%): gemini-4-neon";
    let stale = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan; left: acct 1: Ultra: 7d 79% (stale)): default (Opus 5.5)\n- antigravity (plan; left: 5h 98%, 7d 88% (stale)): gemini-4-neon";
    let static_only = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan): default (Opus 5.5)\n- antigravity (plan): gemini-4-neon";
    assert_eq!(can_start_key(fresh), can_start_key(stale));
    assert_eq!(can_start_key(fresh), can_start_key(static_only));
    assert!(!can_start_key(stale).contains("(stale)"));
    assert!(!can_start_key(stale).contains("left:"));

    let new_model = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan): default (Opus 5.5)\n- antigravity (plan): gemini-4-neon, gemini-4-carbon";
    assert_ne!(can_start_key(static_only), can_start_key(new_model));

    let removed_cli = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- antigravity (plan): gemini-4-neon";
    assert_ne!(can_start_key(static_only), can_start_key(removed_cli));
}

#[test]
fn hosts_key_ignores_volatile_pressure_hints_but_tracks_host_and_cli_changes() {
    let busy_a = "this (darwin/arm64, 14c, 48GB, tools:cargo/node, clis:antigravity:ok,claude:ok, pressure:cpu:elevated · heaviest @Gero (4GB)); nexus (away)";
    let busy_b = "this (darwin/arm64, 14c, 48GB, tools:cargo/node, clis:antigravity:ok,claude:ok, pressure:mem:high · heaviest @Sora (9GB)); nexus (away)";
    let busy_disk = "this (darwin/arm64, 14c, 48GB, tools:cargo/node, clis:antigravity:ok,claude:ok, pressure:disk:elevated [disk applies to builds/own checkouts, shared read-only ok]); nexus (away)";
    let calm = "this (darwin/arm64, 14c, 48GB, tools:cargo/node, clis:antigravity:ok,claude:ok); nexus (away)";
    assert_eq!(hosts_key(busy_a), hosts_key(busy_b));
    assert_eq!(hosts_key(busy_a), hosts_key(busy_disk));
    assert_eq!(hosts_key(busy_a), hosts_key(calm));
    assert!(!hosts_key(busy_a).contains("pressure:"));
    assert!(!hosts_key(busy_disk).contains("pressure:"));

    let with_peer_gen =
        "peer (linux/arm64, 8c, 32GB, pressure:cpu:high · heaviest @A (2GB), update-peer:gen2)";
    let peer_gen_calm = "peer (linux/arm64, 8c, 32GB, update-peer:gen2)";
    assert_eq!(hosts_key(with_peer_gen), hosts_key(peer_gen_calm));

    let cli_exhausted = "this (darwin/arm64, 14c, 48GB, tools:cargo/node, clis:antigravity:low,claude:ok); nexus (away)";
    assert_ne!(hosts_key(calm), hosts_key(cli_exhausted));

    let host_online = "this (darwin/arm64, 14c, 48GB, tools:cargo/node, clis:antigravity:ok,claude:ok); nexus (linux/x86_64, 16c, 64GB)";
    assert_ne!(hosts_key(calm), hosts_key(host_online));
}

#[test]
fn the_week_before_a_clock_change_begins_at_nine_on_its_monday() {
    const ZONE: &str = if cfg!(windows) {
        "PST8PDT"
    } else {
        "America/Los_Angeles"
    };
    const NAME: &str = "the_week_before_a_clock_change_begins_at_nine_on_its_monday";
    if std::env::var("TZ").as_deref() != Ok(ZONE) {
        let module = module_path!().split_once("::").expect("in a crate").1;
        let ran =
            sikemux_process::user_environment::command(std::env::current_exe().expect("this test"))
                .args([
                    &format!("{module}::{NAME}"),
                    "--exact",
                    "--list",
                    "--format=terse",
                ])
                .output()
                .expect("the tests list");
        assert!(
            String::from_utf8_lossy(&ran.stdout).contains(NAME),
            "the test cannot find itself"
        );
        let ran =
            sikemux_process::user_environment::command(std::env::current_exe().expect("this test"))
                .args([&format!("{module}::{NAME}"), "--exact"])
                .env("TZ", ZONE)
                .status()
                .expect("the test runs in Los Angeles");
        assert!(ran.success());
        return;
    }
    let monday_nine_pdt = 1_793_030_400_000;
    let next_monday_nine_pst = 1_793_638_800_000;
    assert_eq!(week_before(next_monday_nine_pst), Some(monday_nine_pdt));
}

#[test]
fn page_shown_records_last_page_without_injecting_lead_transcript_rows() {
    use crate::server::parts::Parts;
    use crate::server::ServerCore;
    use sikemux_process::sync::Locked;
    let dir = tempfile::tempdir().unwrap();
    let core = super::Core::new(Default::default(), Some(dir.path())).unwrap();
    let shown = super::LastPage {
        id: "ef047e9b111122223333444455556666".into(),
        title: "Per-Project IA Review: Playbook vs Project Home".into(),
        agent_id: "agent-hannes".into(),
        name: "Hannes".into(),
    };
    super::page_shown(&core, shown.clone());

    assert_eq!(super::last_page(&core, "agent-hannes", 60_000), Some(shown));
    assert!(
        core.chiefs().state.locked().lines.is_empty(),
        "child page_show must not inject standalone lines into any lead transcript"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_directory_dedups_caps_at_1200_chars_and_isolates_org_spaces() {
    use crate::server::parts::Parts;
    use crate::server::workspace::{
        add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
        SpacesParams, UpdateProjectParams,
    };
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_view::workspace::SpaceInfo;

    let core = super::Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-personal".into(),
                    name: "Personal".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: vec!["space-labs".into(), "space-work".into()],
                },
                SpaceInfo {
                    id: "space-labs".into(),
                    name: "Labs".into(),
                    icon: "flask".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
                SpaceInfo {
                    id: "space-work".into(),
                    name: "Acme".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: None,
                    overlap_spaces: vec!["space-personal".into()],
                },
            ],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let make_proj = |name: &str| {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };

    let benchnode_dir = make_proj("benchnode");
    let portfolio_dir = make_proj("react-portfolio");
    std::fs::write(
        portfolio_dir.join("next.config.mjs"),
        "export default { async redirects() { return [{ destination: 'https://nodelike.com', has: [{ type: 'host', value: 'kishorely.com' }] }]; } };",
    )
    .unwrap();
    let lab_dir = make_proj("toy-lab");
    std::fs::write(lab_dir.join("CNAME"), "lab.nodelike.com\n").unwrap();
    let work_dir = make_proj("acme-web");
    std::fs::write(work_dir.join("CNAME"), "internal.acme.example\n").unwrap();
    let work_sibling_dir = make_proj("acme-api");
    std::fs::write(work_sibling_dir.join("CNAME"), "api.acme.example\n").unwrap();

    let benchnode = add_project(&core, AddProjectParams::at(benchnode_dir))
        .await
        .unwrap();
    let portfolio = add_project(&core, AddProjectParams::at(portfolio_dir))
        .await
        .unwrap();
    let lab = add_project(&core, AddProjectParams::at(lab_dir))
        .await
        .unwrap();
    let work = add_project(&core, AddProjectParams::at(work_dir))
        .await
        .unwrap();
    let work_sib = add_project(&core, AddProjectParams::at(work_sibling_dir))
        .await
        .unwrap();

    for (proj, space_id) in [
        (&benchnode, "space-personal"),
        (&portfolio, "space-personal"),
        (&lab, "space-labs"),
        (&work, "space-work"),
        (&work_sib, "space-work"),
    ] {
        update_project(
            &core,
            UpdateProjectParams::space(proj.id.clone(), Some(space_id.into())),
        )
        .unwrap();
    }

    core.workspaces()
        .set_chief(&benchnode.id, "chief-benchnode", 1)
        .unwrap();
    core.workspaces()
        .set_chief(&work.id, "chief-work", 1)
        .unwrap();

    // Personal chief sees Personal sibling + non-org overlap sibling, NEVER Acme org project.
    let first = super::workspace_directory_untold(&core, "chief-benchnode")
        .expect("personal chief receives directory");
    assert_eq!(first.uri, "sikemux://for-agent/workspace-directory");
    assert!(
        first.text.contains("chief:react-portfolio"),
        "{}",
        first.text
    );
    assert!(first.text.contains("nodelike.com"), "{}", first.text);
    assert!(first.text.contains("kishorely.com"), "{}", first.text);
    assert!(first.text.contains("chief:toy-lab"), "{}", first.text);
    assert!(
        !first.text.contains("acme-web"),
        "org leaked: {}",
        first.text
    );
    assert!(
        !first.text.contains("acme.example"),
        "org domain leaked: {}",
        first.text
    );
    assert!(first.text.chars().count() <= super::WORKSPACE_DIR_CHARS);

    // Cache stability: second call with no changes returns None.
    assert!(super::workspace_directory_untold(&core, "chief-benchnode").is_none());

    // Simulating compaction (forgot_at after seat timestamp) re-injects once cleanly.
    core.chiefs().seat("chief-benchnode", |seat| {
        seat.workspace_dir = Some((first.text.clone(), 0));
    });
    assert!(super::workspace_directory_untold(&core, "chief-benchnode").is_some());

    // Work org chief sees only Work org sibling, NEVER Personal or Labs projects even when overlap_spaces names Personal.
    let work_dir_ctx = super::workspace_directory_untold(&core, "chief-work")
        .expect("work chief receives work directory");
    assert!(
        work_dir_ctx.text.contains("chief:acme-api"),
        "{}",
        work_dir_ctx.text
    );
    assert!(
        !work_dir_ctx.text.contains("react-portfolio"),
        "personal leaked: {}",
        work_dir_ctx.text
    );
    assert!(
        !work_dir_ctx.text.contains("nodelike.com"),
        "personal domain leaked: {}",
        work_dir_ctx.text
    );

    // Hard 1,200-char cap holds with 20 noisy sibling projects.
    for i in 0..20 {
        let dir = make_proj(&format!("sibling-project-number-{i:02}"));
        std::fs::write(
            dir.join("package.json"),
            format!(
                r#"{{"name":"pkg-{i}","homepage":"https://app-{i:02}.nodelike.com","description":"Long mission description for sibling service number {i:02} doing lots of work"}}"#
            ),
        )
        .unwrap();
        let p = add_project(&core, AddProjectParams::at(dir)).await.unwrap();
        update_project(
            &core,
            UpdateProjectParams::space(p.id, Some("space-personal".into())),
        )
        .unwrap();
    }
    let capped = super::workspace_directory_untold(&core, "chief-benchnode")
        .expect("directory refreshes when siblings change");
    assert!(
        capped.text.chars().count() <= super::WORKSPACE_DIR_CHARS,
        "directory exceeded 1200 chars: {}",
        capped.text.chars().count()
    );
    assert!(
        capped.text.contains(&format!(
            "more via {}",
            sikemux_base::cli::tool_hints::WORKER_LIST_ALL
        )),
        "expected overflow note: {}",
        capped.text
    );
}

#[tokio::test]
async fn rotation_and_cap_invariants_across_standing_hire_and_antigravity() {
    use crate::server::chat::cap::{self, KeptMeter};
    use crate::server::chat::rotation::{self, Footing};
    use crate::server::chat::Origin;
    use crate::server::chat_state::ChatParts;
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_process::clock::epoch_ms;
    use sikemux_view::chat::RotationReason;
    use sikemux_view::prefs::PreferenceChange;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let core = super::Core::new(Default::default(), None).unwrap();
    assert!(
        core.preferences().get().chief_rotation,
        "PR 1.3 flips chief_rotation default to true"
    );

    let root = tempfile::tempdir().unwrap();
    let launch_for = |agent_id: &str, provider: &str| ChatLaunch {
        agent_id: agent_id.to_owned(),
        provider: provider.to_owned(),
        program: std::path::PathBuf::from("/nonexistent/agent"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: root.path().to_path_buf(),
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: None,
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };

    // 1. Non-chief persistent Antigravity seat: with chief_rotation=true (default), rotation
    // preempts compact_over_cap; with explicit chief_rotation=false opt-out, fallback
    // compact_over_cap fires at 140K.
    let agy_inserted = core
        .chats()
        .insert(
            &core,
            launch_for("agent-agy-seat", "antigravity"),
            Origin::default(),
            None,
        )
        .unwrap();
    let agy = agy_inserted.chat;
    agy.mark_persistent();
    agy.mark_ready(ChatStart {
        session_id: "ses-agy-seat".to_owned(),
        capabilities: serde_json::json!({}),
        setup: serde_json::json!({}),
    });
    assert!(agy.is_persistent());
    assert!(!agy.chief());

    let kept_meter = |last_call_ms: u64, context: u64, window: u64| -> KeptMeter {
        serde_json::from_value(serde_json::json!({
            "lastCallMs": last_call_ms,
            "context": context,
            "firstContext": 10_000,
            "window": window,
            "compacted": false,
        }))
        .unwrap()
    };

    let now = epoch_ms();
    agy.meter
        .take_up(kept_meter(now.saturating_sub(10_000), 140_000, 200_000));
    assert!(
        !cap::compact_over_cap(&core, &agy, now),
        "rotation::may must preempt Antigravity compact_over_cap when rotation is on by default"
    );

    core.preferences()
        .change(PreferenceChange::ChiefRotation(false));
    assert!(
        cap::compact_over_cap(&core, &agy, now),
        "Antigravity fallback cap must trigger at 140K when rotation is explicitly disabled"
    );

    agy.meter.compaction_failed();
    core.preferences()
        .change(PreferenceChange::ChiefRotation(true));

    // 2. Standing hire (role set) rotates on Away past provider cache_ms ONLY when
    // context >= 55K (never deadlocking on standing-hire exclusion, never rotating light chats).
    let standing_inserted = core
        .chats()
        .insert(
            &core,
            launch_for("agent-standing-codex", "codex"),
            Origin::default(),
            None,
        )
        .unwrap();
    let standing = standing_inserted.chat;
    standing.hired();
    core.names().give(
        sikemux_workspace::server::names::Starting {
            agent_id: "agent-standing-codex",
            project: root.path().display().to_string(),
            provider: Some("codex"),
            resume_id: None,
        },
        std::collections::HashSet::new(),
    );
    core.names()
        .hire_for_role(
            "agent-standing-codex",
            "Captain",
            "Release captain",
            std::collections::HashSet::new(),
        )
        .unwrap();
    let footing = Footing {
        session: "ses-standing-1".to_owned(),
        model: None,
        account: None,
    };
    rotation::runs_on(&standing, footing.clone());

    let old_call = now.saturating_sub(10 * 60_000);
    standing
        .meter
        .take_up(kept_meter(old_call, 40_000, 400_000));
    assert_eq!(
        rotation::due(&core, &standing, &footing),
        None,
        "light standing hire below 55K must not trigger Away rotation"
    );

    standing
        .meter
        .take_up(kept_meter(old_call, 60_000, 400_000));
    assert_eq!(
        rotation::due(&core, &standing, &footing),
        Some(RotationReason::Away),
        "heavy standing hire past provider cache TTL must rotate on Away"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lean_carryover_composes_working_state_open_work_assets_and_verbatim_exchanges_within_24k()
{
    use crate::cli::protocol::HarnessRequest;
    use crate::server::board::{add_card, Adding, By};
    use crate::server::chat::rotation;
    use crate::server::chat::{Origin, Whose};
    use crate::server::harness::page_index::{GeneratedAssetInput, Shown};
    use crate::server::parts::Parts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_fold::ChatEventKind;
    use sikemux_process::clock::epoch_ms;
    use sikemux_process::sync::Locked;
    use sikemux_view::assets::AssetKind;
    use sikemux_view::work::{CommitmentItem, StateItem, WorkingStatePatch};
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let dir = tempfile::tempdir().unwrap();
    let core = super::Core::new(Default::default(), Some(dir.path())).unwrap();
    assert!(
        core.preferences().get().chief_rotation,
        "PR 1.3 flips chief_rotation default to true"
    );

    let proj_dir = dir.path().join("proj-carryover");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let added = add_project(&core, AddProjectParams::at(proj_dir.clone()))
        .await
        .unwrap();
    let project = added.path.to_string_lossy().into_owned();

    let chief_id = "chief-carryover";
    let worker_id = "worker-carryover";
    let register = |id: &str, title: &str, lead: Option<&str>| {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": id,
                "provider": "claude",
                "project": added.id,
                "cwd": proj_dir,
                "title": title,
                "lead": lead,
                "asleep": true,
                "permissionMode": "auto",
            }))
            .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
    };
    register(chief_id, "Chief", None);
    core.workspaces().set_chief(&added.id, chief_id, 1).unwrap();
    core.names().name_chief(chief_id, &project);
    register(worker_id, "Implement PR 1.2 carryover", Some(chief_id));

    let launch = ChatLaunch {
        agent_id: chief_id.to_owned(),
        provider: "claude".to_owned(),
        program: std::path::PathBuf::from("/nonexistent/agent"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: proj_dir.clone(),
        permission_mode: PermissionMode::Bypass,
        model: Some("opus".to_owned()),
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
    chat.feed.seat_chief();
    chat.mark_ready(ChatStart {
        session_id: "ses-carryover-1".to_owned(),
        capabilities: serde_json::json!({}),
        setup: serde_json::json!({}),
    });

    // 1. Persisted WorkingStateStore snapshot for active work.
    let (card_id, _) = add_card(
        &core,
        &project,
        &By::Person,
        Adding {
            title: "Ship Phase 1 carryover".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let now = epoch_ms();
    let board_key = core.boards().state.locked().key(&project);
    core.boards()
        .working_state
        .apply_patch(
            &board_key,
            card_id,
            2,
            WorkingStatePatch {
                set_watermarks: std::iter::once(("pr_sha".to_owned(), "06c994e7c5".to_owned()))
                    .collect(),
                upsert_beliefs: vec![StateItem {
                    key: "cap".to_owned(),
                    summary: "EOQ warm cap stays 85K/100K".to_owned(),
                    updated_at: now,
                }],
                upsert_commitments: vec![CommitmentItem {
                    id: "c1".to_owned(),
                    summary: "Keep chief_rotation false until PR 1.3".to_owned(),
                    owner: Some("@Chief".to_owned()),
                    due_at: None,
                }],
                next_focus: Some(Some("Verify lean carryover char budget".to_owned())),
                ..Default::default()
            },
            now,
        )
        .unwrap();

    // 2. Open call + indexed AssetRef (must stay a compact pointer, never inlining body).
    let _ = crate::server::questions::ask(
        &core,
        &HarnessRequest {
            id: "req-carryover-ask".into(),
            project: project.clone(),
            agent_id: Some(chief_id.into()),
            method: "ask".into(),
            params: serde_json::json!({
                "title": "Confirm rollout",
                "question": "Ready to proceed with Phase 1?",
                "choices": ["Proceed", "Hold"],
            }),
        },
    )
    .await
    .unwrap();
    crate::server::questions::settle(&core);

    let secret_body = "NEVER_INLINE_ARTIFACT_BODY_".repeat(250);
    let body_path = dir.path().join("huge-report.md");
    std::fs::write(&body_path, &secret_body).unwrap();
    core.harness()
        .page_index
        .index_generated_asset(&GeneratedAssetInput {
            id: Some("asset-ptr-01".to_owned()),
            title: "Topology Review Synthesis".to_owned(),
            project: project.clone(),
            agent: worker_id.to_owned(),
            agent_name: "Neon".to_owned(),
            ask: None,
            work_id: Some(card_id as i64),
            asset_kind: AssetKind::Markdown,
            source_path: Some(body_path.to_string_lossy().into_owned()),
            media_meta_json: None,
            version_group: Some("topology-synth".to_owned()),
            starred: true,
        })
        .unwrap();
    core.harness()
        .page_index
        .add(&Shown {
            id: "art-unasked-02".to_owned(),
            title: "Unasked Architecture Note".to_owned(),
            project: project.clone(),
            agent: worker_id.to_owned(),
            name: "Neon".to_owned(),
            ask: None,
        })
        .unwrap();

    // 3. Record 10 large person exchanges; only the last 4-6 verbatim exchanges should carry over.
    for i in 1..=10u32 {
        let asked = format!(
            "Person exchange #{i}: keep exact wording marker_{i} {}",
            "context ".repeat(90)
        );
        let answered = format!(
            "Chief reply #{i}: acknowledged reply_{i} {}",
            "details ".repeat(90)
        );
        chat.record_prompt(None, &asked, &[], &[], Whose::PERSON);
        chat.begin_turn();
        chat.feed.emit(
            ChatEventKind::SessionUpdate,
            serde_json::json!({
                "sessionId": "ses-carryover-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "messageId": format!("msg-{i}"),
                    "content": { "type": "text", "text": answered }
                }
            }),
        );
        chat.finish_turn(serde_json::json!({}));
    }
    chat.rotation
        .note_handoff("Handoff: PR 1.2 carryover & digest suppression ready.".to_owned());

    // Build brief for instruction-capable harness (claude/codex/antigravity).
    let brief_with_sys = rotation::brief_for(&core, &chat, true);
    let msg = &brief_with_sys.message.text;
    let start = msg
        .find("<sikemux-carryover>")
        .expect("<sikemux-carryover> open tag present");
    let end = msg
        .find("</sikemux-carryover>")
        .expect("<sikemux-carryover> close tag present")
        + "</sikemux-carryover>".len();
    let carryover = msg
        .get(start..end)
        .expect("carryover slice on UTF-8 boundary");
    assert!(
        carryover.chars().count() <= 24_000,
        "carryover must be <= 24_000 chars (<= 6K tokens), got {}",
        carryover.chars().count()
    );
    assert!(
        !msg.contains("You are @Chief"),
        "supports_instructions harnesses must keep Seat in system instructions, not message"
    );

    // WorkingStateStore snapshot present.
    assert!(carryover.contains("Verify lean carryover char budget"));
    assert!(carryover.contains("EOQ warm cap stays 85K/100K"));
    assert!(carryover.contains("Keep chief_rotation false until PR 1.3"));
    assert!(carryover.contains("pr_sha=06c994e7c5"));

    // Open work + chief_compaction_continuity present.
    assert!(carryover.contains("Ready to proceed with Phase 1?"));
    assert!(carryover.contains("Implement PR 1.2 carryover"));
    assert!(carryover.contains("Open person requests:"));
    assert!(carryover.contains("Ship Phase 1 carryover"));

    // Compact AssetRef pointer present, full body NEVER inlined.
    assert!(carryover.contains("asset-ptr-01"));
    assert!(carryover.contains("Topology Review Synthesis"));
    assert!(!carryover.contains("NEVER_INLINE_ARTIFACT_BODY_"));

    // Last 4-6 verbatim person exchanges kept; oldest exchanges dropped.
    assert!(carryover.contains("marker_10"));
    assert!(carryover.contains("marker_9"));
    assert!(carryover.contains("marker_8"));
    assert!(carryover.contains("marker_7"));
    assert!(!carryover.contains("marker_1 "));
    assert!(!carryover.contains("marker_2 "));
    let kept_exchanges = (1..=10u32)
        .filter(|i| carryover.contains(&format!("marker_{i} ")))
        .count();
    assert!(
        (4..=6).contains(&kept_exchanges),
        "expected 4-6 verbatim exchanges, got {kept_exchanges}"
    );

    // Non-instruction harness (opencode, grok, empryo) must preserve Seat ahead of `<sikemux-carryover>`.
    let brief_no_sys = rotation::brief_for(&core, &chat, false);
    let no_sys_msg = &brief_no_sys.message.text;
    let seat_pos = no_sys_msg
        .find("You are @Chief")
        .expect("Seat must be prepended for !supports_instructions harnesses");
    let carryover_pos = no_sys_msg
        .find("<sikemux-carryover>")
        .expect("<sikemux-carryover> must follow Seat");
    assert!(seat_pos < carryover_pos);
    let no_sys_end = no_sys_msg
        .find("</sikemux-carryover>")
        .expect("carryover close tag")
        + "</sikemux-carryover>".len();
    assert!(
        no_sys_msg
            .get(carryover_pos..no_sys_end)
            .expect("embedded carryover slice on UTF-8 boundary")
            .chars()
            .count()
            <= 24_000,
        "embedded carryover block for !supports_instructions must remain <= 24_000 chars"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn turn_one_carryover_suppresses_chief_digest_double_injection_and_preserves_turn_two() {
    use crate::server::chat::Origin;
    use crate::server::parts::Parts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_process::clock::epoch_ms;
    use sikemux_process::sync::Locked;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let dir = tempfile::tempdir().unwrap();
    let core = super::Core::new(Default::default(), Some(dir.path())).unwrap();
    let proj_dir = dir.path().join("proj-digest-suppress");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let added = add_project(&core, AddProjectParams::at(proj_dir.clone()))
        .await
        .unwrap();
    let project = added.path.to_string_lossy().into_owned();

    let chief_id = "chief-digest-suppress";
    core.workspaces().set_chief(&added.id, chief_id, 1).unwrap();
    core.names().name_chief(chief_id, &project);

    let chat = core
        .chats()
        .insert(
            &core,
            ChatLaunch {
                agent_id: chief_id.to_owned(),
                provider: "claude".to_owned(),
                program: std::path::PathBuf::from("/nonexistent/agent"),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                cwd: proj_dir.clone(),
                permission_mode: PermissionMode::Bypass,
                model: None,
                model_provider: None,
                effort: None,
                resume_id: None,
                mcp_servers: Vec::new(),
                account: None,
                fallbacks: Vec::new(),
            },
            Origin::default(),
            None,
        )
        .unwrap()
        .chat;
    chat.feed.seat_chief();
    chat.mark_ready(ChatStart {
        session_id: "ses-rotated-1".to_owned(),
        capabilities: serde_json::json!({}),
        setup: serde_json::json!({}),
    });

    // Simulate rotation: started_fresh() updates forgot_at, and a pre-rotation note is queued.
    chat.meter.started_fresh();
    super::ensure_seat(&core, chief_id, &added.id);
    core.chiefs().seat(chief_id, |seat| {
        seat.notes.push((
            epoch_ms().saturating_sub(1_000),
            "Pre-rotation event already covered by carryover".to_owned(),
        ));
    });

    // Turn 1 carrying `<sikemux-carryover>`: chief/digest.rs must inject NOTHING.
    let turn1 = super::digest(&core, chief_id, true).await;
    assert!(
        turn1.is_empty(),
        "Turn 1 with <sikemux-carryover> must suppress chief/digest.rs double-injection, got {} contexts",
        turn1.len()
    );

    // If Turn 1 fails before delivery, rollback restores the pre-rotation note cleanly.
    super::digest_delivered(&core, chief_id, false);
    assert!(
        core.chiefs()
            .state
            .locked()
            .seats
            .get(chief_id)
            .is_some_and(|seat| seat.notes.len() == 1),
        "failed Turn 1 must roll back checkpointed digest state"
    );

    // Re-send Turn 1 with `<sikemux-carryover>` and mark it delivered cleanly.
    let turn1_retry = super::digest(&core, chief_id, true).await;
    assert!(turn1_retry.is_empty());
    super::digest_delivered(&core, chief_id, true);

    // Now record a post-Turn-1 event and verify Turn 2 receives incremental digest cleanly.
    core.chiefs().seat(chief_id, |seat| {
        seat.notes.push((
            epoch_ms() + 10,
            "Post-Turn-1 incremental update from worker".to_owned(),
        ));
    });
    let turn2 = super::digest(&core, chief_id, false).await;
    let digest_ctx = turn2
        .iter()
        .find(|ctx| ctx.uri.ends_with("/digest"))
        .expect("Turn 2 must receive incremental digest context");
    assert!(digest_ctx
        .text
        .contains("Post-Turn-1 incremental update from worker"));
    assert!(
        !digest_ctx
            .text
            .contains("Pre-rotation event already covered by carryover"),
        "Turn 2 must not re-inject pre-rotation events already covered by Turn 1 carryover"
    );
    super::digest_delivered(&core, chief_id, true);
}

#[tokio::test(flavor = "multi_thread")]
async fn eoq_warm_caps_trigger_full_at_85k_standard_and_100k_million_with_55k_away_gate() {
    use crate::server::chat::cap::KeptMeter;
    use crate::server::chat::rotation::{self, Footing};
    use crate::server::chat::Origin;
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_process::clock::epoch_ms;
    use sikemux_view::chat::RotationReason;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let core = super::Core::new(Default::default(), None).unwrap();
    assert!(core.preferences().get().chief_rotation);

    let root = tempfile::tempdir().unwrap();
    let launch_for = |agent_id: &str, provider: &str, model: Option<&str>| ChatLaunch {
        agent_id: agent_id.to_owned(),
        provider: provider.to_owned(),
        program: std::path::PathBuf::from("/nonexistent/agent"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: root.path().to_path_buf(),
        permission_mode: PermissionMode::Bypass,
        model: model.map(str::to_owned),
        model_provider: None,
        effort: None,
        resume_id: None,
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    let kept_meter = |last_call_ms: u64, context: u64, window: u64| -> KeptMeter {
        serde_json::from_value(serde_json::json!({
            "lastCallMs": last_call_ms,
            "context": context,
            "firstContext": 10_000,
            "window": window,
            "compacted": false,
        }))
        .unwrap()
    };

    let now = epoch_ms();

    // 1. 200K-class standard model rotates warm at 85K (not at 84,999).
    let std_chat = core
        .chats()
        .insert(
            &core,
            launch_for("seat-std-200k", "claude", Some("opus")),
            Origin::default(),
            None,
        )
        .unwrap()
        .chat;
    std_chat.mark_persistent();
    std_chat.mark_ready(ChatStart {
        session_id: "ses-std-1".to_owned(),
        capabilities: serde_json::json!({}),
        setup: serde_json::json!({}),
    });
    let std_footing = Footing {
        session: "ses-std-1".to_owned(),
        model: Some("opus".to_owned()),
        account: None,
    };
    rotation::runs_on(&std_chat, std_footing.clone());

    std_chat
        .meter
        .take_up(kept_meter(now.saturating_sub(5_000), 84_999, 200_000));
    assert!(!rotation::full_at_rest(&core, &std_chat, "ses-std-1"));

    std_chat
        .meter
        .take_up(kept_meter(now.saturating_sub(5_000), 85_000, 200_000));
    assert!(rotation::full_at_rest(&core, &std_chat, "ses-std-1"));
    rotation::readied(&std_chat, "ses-std-1", None);
    assert_eq!(
        rotation::due(&core, &std_chat, &std_footing),
        Some(RotationReason::Full)
    );

    // 2. 1M-class model rotates warm at 100K (not at 99,999), staying well below 140K fallback.
    let million_chat = core
        .chats()
        .insert(
            &core,
            launch_for("seat-agy-1m", "antigravity", Some("gemini-4-neon")),
            Origin::default(),
            None,
        )
        .unwrap()
        .chat;
    million_chat.mark_persistent();
    million_chat.mark_ready(ChatStart {
        session_id: "ses-1m-1".to_owned(),
        capabilities: serde_json::json!({}),
        setup: serde_json::json!({}),
    });
    let million_footing = Footing {
        session: "ses-1m-1".to_owned(),
        model: Some("gemini-4-neon".to_owned()),
        account: None,
    };
    rotation::runs_on(&million_chat, million_footing.clone());

    million_chat
        .meter
        .take_up(kept_meter(now.saturating_sub(5_000), 99_999, 1_000_000));
    assert!(!rotation::full_at_rest(&core, &million_chat, "ses-1m-1"));

    million_chat
        .meter
        .take_up(kept_meter(now.saturating_sub(5_000), 100_000, 1_000_000));
    assert!(rotation::full_at_rest(&core, &million_chat, "ses-1m-1"));
    rotation::readied(&million_chat, "ses-1m-1", None);
    assert_eq!(
        rotation::due(&core, &million_chat, &million_footing),
        Some(RotationReason::Full)
    );
}
