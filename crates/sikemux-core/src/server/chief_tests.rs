use super::{can_start_key, week_before};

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
        capped.text.contains("more via agent_list"),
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
        !core.preferences().get().chief_rotation,
        "PR 1.1 must keep chief_rotation default false"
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

    // 1. Non-chief persistent Antigravity seat: with chief_rotation=false (default), fallback
    // compact_over_cap fires at 140K; with chief_rotation=true, rotation preempts it cleanly.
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
        cap::compact_over_cap(&core, &agy, now),
        "Antigravity fallback cap must trigger at 140K when rotation is off"
    );

    agy.meter.compaction_failed();
    core.preferences()
        .change(PreferenceChange::ChiefRotation(true));
    assert!(
        !cap::compact_over_cap(&core, &agy, now),
        "rotation::may must preempt Antigravity compact_over_cap when rotation is on"
    );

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
