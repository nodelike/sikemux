use std::collections::BTreeMap;
use std::sync::Arc;

use sikemux_fold::ChatEventKind;
use sikemux_wire::protocol::{AgentStatus, ChatLaunch, PermissionMode};

use super::*;
use crate::server::chat::Origin;
use crate::server::ServerCore;

fn listed(id: &str, name: &str, cli: &str, reach: Reach) -> Listed {
    Listed {
        agent_id: id.to_owned(),
        name: Some(name.to_owned()),
        project: "/repo".to_owned(),
        cli: cli.to_owned(),
        title: Some("Investigation".to_owned()),
        status: AgentStatus::Idle,
        parent: Some("agent-chief".to_owned()),
        active_at: None,
        rank: 0,
        reach,
    }
}

fn insert_chat(core: &Arc<Core>, id: &str, provider: &str, env: BTreeMap<String, String>) {
    let launch = ChatLaunch {
        agent_id: id.into(),
        provider: provider.into(),
        cwd: "/repo".into(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env,
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::WorkspaceWrite,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let chat = core
        .chats()
        .insert(core, launch, Origin::default(), None)
        .unwrap()
        .chat;
    chat.feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "Check the simulator setup" }),
    );
    chat.feed.emit(ChatEventKind::TurnStarted, json!({}));
    chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Android emulator is booted on API 35." }
            }
        }),
    );
    chat.feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
}

#[tokio::test]
async fn non_claude_chats_are_askable_and_answer_from_normalized_feed() {
    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    for (id, name, cli) in [
        ("agent-asuna", "Asuna", "antigravity"),
        ("agent-codex", "Baki", "codex"),
        ("agent-oc", "Chisato", "opencode"),
        ("agent-grok", "Denji", "grok"),
    ] {
        insert_chat(&core, id, cli, BTreeMap::new());
        let target = listed(id, name, cli, Reach::Chat);
        assert!(askable(&core, &target), "{cli} chat should be askable");

        let words = said(&core, id).unwrap();
        assert_eq!(words, vec!["Android emulator is booted on API 35."]);

        let mut captured_prompt = String::new();
        let reply = answer_with(
            &core,
            "agent-chief",
            &target,
            "Which Android API level is running?",
            |prompt, _| {
                captured_prompt = prompt.to_owned();
                Ok("API 35.".to_owned())
            },
        )
        .unwrap();
        assert_eq!(reply["answer"], json!("API 35."));
        assert_eq!(reply["name"], json!(format!("@{name}")));
        assert!(captured_prompt.contains("Android emulator is booted on API 35."));
        assert!(captured_prompt.contains("Which Android API level is running?"));

        // Repeat question within 2 minutes hits cache without invoking the model again.
        let cached = answer_with(
            &core,
            "agent-chief",
            &target,
            "Which Android API level is running?",
            |_, _| Err("cached answer should not call model".to_owned()),
        )
        .unwrap();
        assert_eq!(cached["answer"], json!("API 35."));
        assert!(cached["note"].as_str().unwrap().contains("same answer"));
    }
}

#[tokio::test]
async fn answerers_pick_target_then_caller_then_host_without_mixing_accounts() {
    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    insert_chat(
        &core,
        "agent-asuna",
        "antigravity",
        BTreeMap::from([(
            "SIKEMUX_ANTIGRAVITY_HOME".to_owned(),
            "/accounts/gemini-work".to_owned(),
        )]),
    );
    insert_chat(
        &core,
        "agent-chief-claude",
        "claude",
        BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_owned(),
            "/accounts/claude-work".to_owned(),
        )]),
    );
    insert_chat(
        &core,
        "agent-baki-codex",
        "codex",
        BTreeMap::from([("CODEX_HOME".to_owned(), "/accounts/codex-work".to_owned())]),
    );

    let asuna = listed("agent-asuna", "Asuna", "antigravity", Reach::Chat);
    let baki = listed("agent-baki-codex", "Baki", "codex", Reach::Chat);

    // Antigravity target + Claude caller -> Claude caller's account first, never Gemini's path.
    let picked = answerers(&core, &asuna, Some("agent-chief-claude"));
    assert_eq!(
        picked.first(),
        Some(&Answerer {
            kind: AgentKind::Claude,
            account: Some("/accounts/claude-work".to_owned()),
        })
    );
    assert!(
        picked
            .iter()
            .all(|a| a.account.as_deref() != Some("/accounts/gemini-work")),
        "non-Claude/Codex account path must never leak into Claude/Codex answerers"
    );

    // Codex target + Claude caller -> target's Codex account first, then caller's Claude account.
    let picked = answerers(&core, &baki, Some("agent-chief-claude"));
    assert_eq!(
        picked.first(),
        Some(&Answerer {
            kind: AgentKind::Codex,
            account: Some("/accounts/codex-work".to_owned()),
        })
    );
    assert_eq!(
        picked.get(1),
        Some(&Answerer {
            kind: AgentKind::Claude,
            account: Some("/accounts/claude-work".to_owned()),
        })
    );

    // Antigravity target + Antigravity caller -> host fallback [Claude, Codex].
    let picked = answerers(&core, &asuna, Some("agent-asuna"));
    assert_eq!(
        picked.iter().map(|a| a.kind).collect::<Vec<_>>(),
        vec![AgentKind::Claude, AgentKind::Codex]
    );
}

#[test]
fn remote_and_unreadable_terminal_agents_are_not_askable() {
    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let remote = listed("agent-remote", "Studio", "claude", Reach::Remote);
    assert!(!askable(&core, &remote));

    let terminal = listed("agent-term", "Term", "opencode", Reach::Terminal);
    assert!(!askable(&core, &terminal));
    let err = answer_with(&core, "agent-chief", &terminal, "Status?", |_, _| {
        Err("model should not be called".to_owned())
    })
    .unwrap_err();
    assert!(err.contains("without one to see its screen"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn asleep_sibling_chief_consult_includes_project_card_and_pinned_memory() {
    use crate::server::access::Peer;
    use crate::server::memory::{person_add, MemoryAddParams, NewMemory};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_view::memory::Store;

    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let portfolio_dir = dir.path().join("react-portfolio");
    std::fs::create_dir_all(portfolio_dir.join("src/lib")).unwrap();
    std::fs::write(
        portfolio_dir.join("next.config.mjs"),
        "export default { async redirects() { return [{ destination: 'https://nodelike.com', has: [{ type: 'host', value: 'kishorely.com' }] }]; } };",
    )
    .unwrap();

    let project = add_project(&core, AddProjectParams::at(portfolio_dir))
        .await
        .unwrap();
    let project_path = project.path.to_string_lossy().into_owned();
    person_add(
        &core,
        Peer::Local,
        MemoryAddParams {
            project: project_path.clone(),
            entry: NewMemory::Knowledge {
                text: "Canonical personal blog and brand site lives at nodelike.com.".into(),
                about: Vec::new(),
                sensitive: false,
                check: None,
                store: Store::Project,
                pinned: true,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();

    let asleep_chief = Listed {
        agent_id: format!("unopened-chief:{}", project.id),
        name: Some("Chief".to_owned()),
        project: project_path,
        cli: "claude".to_owned(),
        title: Some("@Chief (react-portfolio)".to_owned()),
        status: AgentStatus::Asleep,
        parent: None,
        active_at: None,
        rank: u32::MAX,
        reach: Reach::Asleep,
    };

    let mut captured_prompt = String::new();
    let reply = answer_with(
        &core,
        "agent-chief-benchnode",
        &asleep_chief,
        "Do you own nodelike.com?",
        |prompt, _| {
            captured_prompt = prompt.to_owned();
            Ok("Yes, react-portfolio owns nodelike.com and kishorely.com.".to_owned())
        },
    )
    .expect("asleep sibling chief consult should succeed without waking");

    assert!(
        captured_prompt.contains("nodelike.com"),
        "{captured_prompt}"
    );
    assert!(
        captured_prompt.contains("kishorely.com"),
        "{captured_prompt}"
    );
    assert!(
        captured_prompt.contains("Canonical personal blog"),
        "{captured_prompt}"
    );
    assert_eq!(
        reply["answer"],
        json!("Yes, react-portfolio owns nodelike.com and kishorely.com.")
    );
}

#[tokio::test]
async fn stopped_worker_with_env_line_still_answers_and_strips_secret_lines() {
    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let launch = ChatLaunch {
        agent_id: "agent-serpico".into(),
        provider: "claude".into(),
        cwd: "/repo".into(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::WorkspaceWrite,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let chat = core
        .chats()
        .insert(&core, launch, Origin::default(), None)
        .unwrap()
        .chat;
    chat.feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "<agent-message from=\"@Chief\">Run the eval</agent-message>" }),
    );
    chat.feed.emit(ChatEventKind::TurnStarted, json!({}));
    chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {
                    "type": "text",
                    "text": "Eval completed cleanly.\nCUDA_VISIBLE_DEVICES=0\nAPI_KEY=sk-live-1234567890abcdef123456\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7\n-----END PRIVATE KEY-----\nScore: 94.2% across 500 prompts."
                }
            }
        }),
    );
    chat.feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    let target = listed("agent-serpico", "Serpico", "claude", Reach::Stopped);
    let words = said(&core, "agent-serpico").unwrap();
    assert_eq!(words.len(), 1);
    assert!(words[0].contains("Eval completed cleanly."), "{words:?}");
    assert!(words[0].contains("Score: 94.2%"), "{words:?}");
    assert!(!words[0].contains("CUDA_VISIBLE_DEVICES"), "{words:?}");
    assert!(!words[0].contains("sk-live-"), "{words:?}");
    assert!(!words[0].contains("BEGIN PRIVATE KEY"), "{words:?}");
    assert!(!words[0].contains("MIIEvQIBADAN"), "{words:?}");

    let mut captured_prompt = String::new();
    let reply = answer_with(
        &core,
        "agent-chief",
        &target,
        "What was the eval score?",
        |prompt, _| {
            captured_prompt = prompt.to_owned();
            Ok("94.2% across 500 prompts.".to_owned())
        },
    )
    .unwrap();
    assert_eq!(reply["answer"], json!("94.2% across 500 prompts."));
    assert!(captured_prompt.contains("Score: 94.2%"));
    assert!(!captured_prompt.contains("sk-live-"));
}

#[tokio::test]
async fn live_antigravity_lone_dash_mid_turn_is_not_passed_as_said() {
    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let launch = ChatLaunch {
        agent_id: "agent-kunimitsu".into(),
        provider: "antigravity".into(),
        cwd: "/repo".into(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::WorkspaceWrite,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let chat = core
        .chats()
        .insert(&core, launch, Origin::default(), None)
        .unwrap()
        .chat;
    chat.feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "Inspect the failure" }),
    );
    chat.feed.emit(ChatEventKind::TurnStarted, json!({}));
    chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "-" }
            }
        }),
    );
    chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "read_file"
            }
        }),
    );
    chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "-" }
            }
        }),
    );

    assert!(said(&core, "agent-kunimitsu").unwrap().is_empty());
}
