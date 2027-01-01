use super::*;
use crate::agent_accounts::usage::{Usage, UsageResetAt};

#[test]
fn every_signed_in_agent_stays_visible_and_long_lists_fold_to_agent_list() {
    let agents = vec![
        StartableAgent {
            cli: "claude".into(),
            billing: Billing::Plan,
            room: Some("acct 1: Ultra: 7d 0% (resets 3h); acct 2: Ultra: 7d 20%".into()),
            room_levels: vec![vec![Some(0)], vec![Some(20)]],
            models: vec![
                "default (Opus 5.5)".into(),
                "fable (Fable 5.2)".into(),
                "sonnet (Sonnet 5.5)".into(),
                "haiku (Haiku 5.5)".into(),
            ],
        },
        StartableAgent {
            cli: "codex".into(),
            billing: Billing::Plan,
            room: Some("Free: 30d 100%".into()),
            room_levels: vec![vec![Some(100)]],
            models: (0..29).map(|i| format!("gpt-model-{i}")).collect(),
        },
        StartableAgent {
            cli: "opencode".into(),
            billing: Billing::PerToken,
            room: None,
            room_levels: Vec::new(),
            models: (0..137)
                .map(|i| format!("vendor/model-{i} $0.1/$0.5"))
                .collect(),
        },
        StartableAgent {
            cli: "antigravity".into(),
            billing: Billing::Plan,
            room: Some(
                "5h 100%, 7d 100%, Claude and GPT · 5h 100%, Claude and GPT · 7d 100%".into(),
            ),
            room_levels: vec![vec![Some(100), Some(100), Some(100), Some(100)]],
            models: vec![
                "gemini-4-neon".into(),
                "gemini-4-carbon".into(),
                "claude-opus-5-5".into(),
            ],
        },
    ];
    let text = agents_text(&agents).expect("can-start text");
    assert!(text.contains("- claude (plan; left: "));
    assert!(text.contains("haiku (Haiku 5.5)"));
    assert!(text.contains("- codex (plan; left: Free: 30d 100%): gpt-model-0, gpt-model-1, gpt-model-2, gpt-model-3, +25 more"));
    assert!(text.contains("- opencode (paid per token): "));
    assert!(text.contains("+133 more"));
    assert!(text.contains("- antigravity (plan; left: 5h 100%"));
    assert!(text.contains("gemini-4-neon, gemini-4-carbon, claude-opus-5-5"));
    assert!(!text.contains("more agents"));
    assert!(text.contains(r#"worker(action: "list", models:"#));
}

#[test]
fn format_reading_orders_windows_and_marks_low_resets_and_stale() {
    let now = 1_800_000_000_000_u64;
    let reading = Reading {
        read_at: now - READING_STALE_AFTER_MS - 1,
        usage: Usage {
            provider: "antigravity".into(),
            plan: None,
            tier: None,
            windows: vec![
                UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 95.0,
                    resets_at: Some(UsageResetAt::Unix((now / 1000) + 3 * 3600 + 60)),
                    window_minutes: Some(10_080),
                },
                UsageWindow {
                    label: "5h".into(),
                    scope: None,
                    used_percent: 0.0,
                    resets_at: None,
                    window_minutes: Some(300),
                },
                UsageWindow {
                    label: "Claude and GPT · 7d".into(),
                    scope: Some("Claude and GPT".into()),
                    used_percent: 0.0,
                    resets_at: None,
                    window_minutes: Some(10_080),
                },
                UsageWindow {
                    label: "Claude and GPT · 5h".into(),
                    scope: Some("Claude and GPT".into()),
                    used_percent: 10.0,
                    resets_at: None,
                    window_minutes: Some(300),
                },
            ],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    };
    assert_eq!(
        format_reading(Some(&reading), now),
        "5h 100% left, 7d 5% left (resets 3h), Claude and GPT · 5h 90% left, Claude and GPT · 7d 100% left (stale)"
    );
}

#[test]
fn room_context_labels_remaining_quota_and_exhausted_windows() {
    let now = 1_800_000_000_000_u64;
    let antigravity = Reading {
        read_at: now,
        usage: Usage {
            provider: "antigravity".into(),
            plan: None,
            tier: None,
            windows: vec![
                UsageWindow {
                    label: "5h".into(),
                    scope: None,
                    used_percent: 0.0,
                    resets_at: None,
                    window_minutes: Some(300),
                },
                UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 1.0,
                    resets_at: None,
                    window_minutes: Some(10_080),
                },
            ],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    };
    let codex = Reading {
        read_at: now,
        usage: Usage {
            provider: "codex".into(),
            plan: Some("plus".into()),
            tier: Some("Plus".into()),
            windows: vec![UsageWindow {
                label: "7d".into(),
                scope: None,
                used_percent: 100.0,
                resets_at: None,
                window_minutes: Some(10_080),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    };
    let claude = Reading {
        read_at: now,
        usage: Usage {
            provider: "claude".into(),
            plan: Some("ultra".into()),
            tier: Some("Ultra".into()),
            windows: vec![UsageWindow {
                label: "7d".into(),
                scope: None,
                used_percent: 100.0,
                resets_at: Some(UsageResetAt::Unix((now / 1000) + 3 * 3600 + 60)),
                window_minutes: Some(10_080),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    };
    let rooms = [
        AgentRoom {
            cli: "claude".into(),
            summary: format_accounts_room(&[Some(claude)], now),
            accounts: vec![vec![Some(0)]],
        },
        AgentRoom {
            cli: "codex".into(),
            summary: format_accounts_room(&[Some(codex)], now),
            accounts: vec![vec![Some(0)]],
        },
        AgentRoom {
            cli: "antigravity".into(),
            summary: format_accounts_room(&[Some(antigravity)], now),
            accounts: vec![vec![Some(100), Some(99)]],
        },
    ];
    let refs: Vec<&AgentRoom> = rooms.iter().collect();
    let context = room_context(&refs).expect("quota-room context");
    assert_eq!(context.uri, "sikemux://for-agent/quota-room");
    assert_eq!(context.title, "Remaining quota");
    assert_eq!(
        context.text,
        "Remaining quota (% left; 100% = full room, 0% = exhausted): claude: Ultra: 7d 0% left (exhausted, resets 3h) | codex: Plus: 7d 0% left (exhausted) | antigravity: 5h 100% left, 7d 99% left"
    );
}

#[test]
fn static_catalog_omits_volatile_room_and_quota_ticks_ignore_small_shifts() {
    let mut a = StartableAgent {
        cli: "claude".into(),
        billing: Billing::Plan,
        room: Some("Ultra: 7d 80%".into()),
        room_levels: vec![vec![Some(80)]],
        models: vec!["default (Opus 5.5)".into()],
    };
    let text_a = agents_text_with_room(&[a.clone()], false).unwrap();
    a.room = Some("Ultra: 7d 79%".into());
    let text_b = agents_text_with_room(&[a], false).unwrap();
    assert_eq!(text_a, text_b);
    assert!(!text_a.contains("left:"));

    let prev = vec![vec![Some(80)]];
    assert!(!quota_changed(Some(&prev), &[vec![Some(79)]]));
    assert!(!quota_changed(Some(&prev), &[vec![Some(66)]]));
    assert!(quota_changed(Some(&prev), &[vec![Some(65)]]));

    let near_25 = vec![vec![Some(26)]];
    assert!(quota_changed(Some(&near_25), &[vec![Some(24)]]));

    let near_10 = vec![vec![Some(11)]];
    assert!(quota_changed(Some(&near_10), &[vec![Some(9)]]));

    let near_zero = vec![vec![Some(2)]];
    assert!(quota_changed(Some(&near_zero), &[vec![Some(0)]]));
}

#[test]
fn stale_past_reset_reading_does_not_report_100_percent_left() {
    let now = 1_800_000_000_000_u64;
    let reading = Reading {
        read_at: now - 5 * 24 * 3_600_000,
        usage: Usage {
            provider: "claude".into(),
            plan: Some("ultra".into()),
            tier: Some("Ultra".into()),
            windows: vec![
                UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 56.0,
                    resets_at: Some(UsageResetAt::Unix((now / 1000) - 3 * 86_400)),
                    window_minutes: Some(10_080),
                },
                UsageWindow {
                    label: "Fable · 7d".into(),
                    scope: Some("Fable".into()),
                    used_percent: 90.0,
                    resets_at: Some(UsageResetAt::Unix((now / 1000) - 3 * 86_400)),
                    window_minutes: Some(10_080),
                },
            ],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    };
    let formatted = format_reading(Some(&reading), now);
    assert!(!formatted.contains("100% left"), "{formatted}");
    assert_eq!(
        formatted,
        "Ultra: 7d unverified, Fable · 7d unverified (stale)"
    );
    assert_eq!(reading_levels(Some(&reading), now), vec![None, None]);
}

#[test]
fn inactive_subscription_reading_omits_tier_and_quota_left() {
    let now = 1_800_000_000_000_u64;
    let reading = Reading {
        read_at: now,
        usage: Usage {
            provider: "claude".into(),
            plan: None,
            tier: None,
            windows: Vec::new(),
            unavailable_reason: Some(usage::SUBSCRIPTION_PAST_DUE.into()),
            resets: None,
            light: false,
        },
    };
    let formatted = format_reading(Some(&reading), now);
    assert!(!formatted.contains("Ultra"), "{formatted}");
    assert!(!formatted.contains("100% left"), "{formatted}");
    assert_eq!(formatted, usage::SUBSCRIPTION_PAST_DUE);
    assert_eq!(reading_levels(Some(&reading), now), vec![None]);
}

#[test]
fn unpaid_launcher_is_excluded_from_signed_in_and_billing_room() {
    let now = 1_800_000_000_000_u64;
    let unpaid_dir = tempfile::tempdir().expect("unpaid dir");
    let active_dir = tempfile::tempdir().expect("active dir");
    let unpaid_path = unpaid_dir.path().to_str().expect("unpaid path").to_owned();
    let active_path = active_dir.path().to_str().expect("active path").to_owned();
    unpaid::mark("claude", Some(&unpaid_path));

    let make_launcher = |id: &str, config_path: String| Launcher {
        id: id.into(),
        label: id.into(),
        agent: crate::launch::AgentSpec {
            provider: "claude".into(),
            executable_path: None,
            config_path: Some(config_path),
            environment_keys: Vec::new(),
        },
        permission_mode: Default::default(),
        program: None,
        status: Some(AgentStatus::Ready {
            account: Some("subscription".into()),
        }),
    };
    let unpaid_launcher = make_launcher("claude-unpaid", unpaid_path.clone());
    let active_launcher = make_launcher("claude-active", active_path);

    assert!(!is_signed_in(&unpaid_launcher));
    assert!(is_signed_in(&active_launcher));

    let (_, room, levels) = billing_and_room("claude", &[unpaid_launcher, active_launcher], now);
    assert_eq!(levels.len(), 1);
    assert_eq!(room.as_deref(), Some("room unread"));

    unpaid::clear("claude", Some(&unpaid_path));
}

#[test]
fn free_plan_codex_reading_formats_without_paid_quota_room() {
    let now = 1_800_000_000_000_u64;
    let reading = Reading {
        read_at: now,
        usage: Usage {
            provider: "codex".into(),
            plan: Some("free".into()),
            tier: Some("Free".into()),
            windows: vec![UsageWindow {
                label: "30d".into(),
                scope: None,
                used_percent: 0.0,
                resets_at: None,
                window_minutes: Some(43_200),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    };
    let formatted = format_reading(Some(&reading), now);
    assert_eq!(formatted, "Free (no paid subscription)");
    assert!(!formatted.contains("100% left"), "{formatted}");
    assert!(!formatted.contains("30d"), "{formatted}");
    assert_eq!(reading_levels(Some(&reading), now), vec![None]);
}

#[test]
fn free_plan_codex_is_excluded_from_can_start_role_routing_and_host_clis() {
    use crate::agent_accounts::status::{self, AccountStatus, Checked};
    use crate::agent_accounts::{Book, Profile};
    use crate::server::agent_accounts::Placing;
    use crate::server::hosts::machine::status_here;
    use crate::server::role_routing::{self, RoleRequest};
    use crate::server::workspace::ModelPick;
    use crate::server::ServerCore;

    let data_dir = tempfile::tempdir().expect("data dir");
    let project_dir = tempfile::tempdir().expect("project dir");
    let codex_free_dir = tempfile::tempdir().expect("codex free dir");
    let codex_status_only_dir = tempfile::tempdir().expect("codex status-only dir");
    let claude_dir = tempfile::tempdir().expect("claude dir");
    let agy_dir = tempfile::tempdir().expect("agy dir");

    let codex_free_path = codex_free_dir.path().to_str().unwrap().to_owned();
    let codex_status_only_path = codex_status_only_dir.path().to_str().unwrap().to_owned();
    let claude_path = claude_dir.path().to_str().unwrap().to_owned();
    let agy_path = agy_dir.path().to_str().unwrap().to_owned();

    let core = Core::new(Default::default(), Some(data_dir.path())).expect("core");
    let make_launcher = |id: &str, provider: &str, config_path: String, account: &str| Launcher {
        id: id.into(),
        label: id.into(),
        agent: crate::launch::AgentSpec {
            provider: provider.into(),
            executable_path: None,
            config_path: Some(config_path),
            environment_keys: Vec::new(),
        },
        permission_mode: Default::default(),
        program: None,
        status: Some(AgentStatus::Ready {
            account: Some(account.into()),
        }),
    };

    usage::remember(
        "codex",
        Some(&codex_free_path),
        Usage {
            provider: "codex".into(),
            plan: Some("free".into()),
            tier: Some("Free".into()),
            windows: vec![UsageWindow {
                label: "30d".into(),
                scope: None,
                used_percent: 0.0,
                resets_at: None,
                window_minutes: Some(43_200),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    usage::remember(
        "claude",
        Some(&claude_path),
        Usage {
            provider: "claude".into(),
            plan: Some("ultra".into()),
            tier: Some("Ultra".into()),
            windows: vec![UsageWindow {
                label: "7d".into(),
                scope: None,
                used_percent: 20.0,
                resets_at: None,
                window_minutes: Some(10_080),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    usage::remember(
        "antigravity",
        Some(&agy_path),
        Usage {
            provider: "antigravity".into(),
            plan: None,
            tier: None,
            windows: vec![UsageWindow {
                label: "5h".into(),
                scope: None,
                used_percent: 10.0,
                resets_at: None,
                window_minutes: Some(300),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    let generation = status::generation();
    status::keep(
        "codex",
        Some(&codex_status_only_path),
        &Checked {
            status: AgentStatus::Ready {
                account: Some("subscription".into()),
            },
            account: Some(Ok(AccountStatus {
                signed_in: true,
                plan: Some("free".into()),
                method: Some("subscription".into()),
                ..AccountStatus::default()
            })),
        },
        generation,
    );

    let codex_models = json!([{
        "id": "model",
        "type": "select",
        "currentValue": "gpt-6-astra",
        "options": [
            { "value": "gpt-6-astra", "name": "GPT-6 Astra" },
            { "value": "gpt-5.6-sol", "name": "GPT-5.6 Sol" },
            { "value": "gpt-5.6-terra", "name": "GPT-5.6 Terra" },
            { "value": "gpt-5.6-luna", "name": "GPT-5.6 Luna" }
        ]
    }]);
    core.workspaces()
        .note_config_options("codex", &codex_models, &ModelPick::default());

    let codex_free = make_launcher("codex", "codex", codex_free_path.clone(), "subscription");
    let codex_status_only = make_launcher(
        "codex-status-only",
        "codex",
        codex_status_only_path.clone(),
        "subscription",
    );
    let claude = make_launcher("claude", "claude", claude_path.clone(), "subscription");
    let agy = make_launcher(
        "antigravity",
        "antigravity",
        agy_path.clone(),
        "subscription",
    );

    assert!(!is_signed_in(&codex_free));
    assert!(!is_signed_in(&codex_status_only));

    core.workspaces()
        .set_launchers(vec![codex_free.clone(), claude, agy]);

    let catalog = for_chief(&core, project_dir.path());
    let can_start_ctx = catalog
        .static_contexts
        .iter()
        .find(|ctx| ctx.uri == "sikemux://for-agent/can-start")
        .expect("can-start context");
    assert!(
        !can_start_ctx.text.contains("codex"),
        "can-start must not advertise Free codex: {}",
        can_start_ctx.text
    );
    assert!(
        !can_start_ctx.text.contains("gpt-6-astra"),
        "can-start must not advertise paid flagship models for Free codex: {}",
        can_start_ctx.text
    );
    assert!(can_start_ctx.text.contains("- claude (plan)"));
    assert!(can_start_ctx.text.contains("- antigravity (plan)"));

    let role_routing_ctx = catalog
        .static_contexts
        .iter()
        .find(|ctx| ctx.uri == "sikemux://for-agent/role-routing")
        .expect("role-routing context");
    assert!(
        !role_routing_ctx.text.contains("codex"),
        "role-routing must not recommend Free codex: {}",
        role_routing_ctx.text
    );

    assert!(
        !catalog.rooms.iter().any(|room| room.cli == "codex"),
        "quota-room must not report Free codex as paid quota"
    );

    let tool_all = for_tool(&core, project_dir.path(), "all").expect("agent_list models=all");
    let tool_agents = tool_all["agents"].as_array().expect("agents array");
    assert!(!tool_agents.iter().any(|agent| agent["cli"] == "codex"));
    let tool_roles = tool_all["roles"].as_array().expect("roles array");
    assert!(!tool_roles.iter().any(|role| {
        role["chain"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|candidate| candidate.as_str().is_some_and(|c| c.contains("codex")))
    }));

    let tool_codex_err =
        for_tool(&core, project_dir.path(), "codex").expect_err("Free codex must not offer models");
    assert!(
        tool_codex_err.contains("Free (no paid subscription)"),
        "{tool_codex_err}"
    );
    assert!(!tool_codex_err.contains("gpt-6-astra"), "{tool_codex_err}");

    let host_status = status_here(&core);
    assert_eq!(
        host_status.cli_room("codex"),
        None,
        "host clis must not report Free codex as having paid room: {:?}",
        host_status.clis
    );
    assert!(!host_status.clis.iter().any(|entry| entry.cli == "codex"));
    assert_eq!(host_status.cli_room("claude"), Some(80));
    assert_eq!(host_status.cli_room("antigravity"), Some(90));

    let book = Book {
        profiles: vec![Profile {
            id: "builtin-codex".into(),
            name: "Codex".into(),
            provider: "codex".into(),
            accent: String::new(),
            executable_path: None,
            config_path: Some(codex_free_path.clone()),
            environment_keys: Vec::new(),
        }],
        ..Book::default()
    };
    assert!(
        crate::server::agent_accounts::with_quota(&book, "codex", &Placing::default()).is_none(),
        "Free codex must not count as eligible quota in account placement"
    );

    // When only Free codex is installed, role_routing::resolve refuses it with a clear Free-plan reason.
    core.workspaces().set_launchers(vec![codex_free]);
    let resolve_err = role_routing::resolve(
        &core,
        RoleRequest {
            project: "",
            cwd: project_dir.path(),
            role: "deep",
            lead_cli: None,
            explicit_cli: None,
            explicit_model: None,
            explicit_effort: None,
            explicit_provider: None,
        },
    )
    .expect_err("role routing must not pick Free codex");
    assert!(
        resolve_err.contains("free plan (no paid subscription)"),
        "{resolve_err}"
    );

    usage::forget("codex", Some(&codex_free_path));
    usage::forget("claude", Some(&claude_path));
    usage::forget("antigravity", Some(&agy_path));
    status::forget(Some("codex"), Some(&codex_status_only_path));
}

#[test]
fn paid_codex_plans_and_api_key_remain_eligible_across_catalog_routing_and_hosts() {
    use crate::server::hosts::machine::status_here;
    use crate::server::workspace::ModelPick;
    use crate::server::ServerCore;

    let data_dir = tempfile::tempdir().expect("data dir");
    let project_dir = tempfile::tempdir().expect("project dir");
    let core = Core::new(Default::default(), Some(data_dir.path())).expect("core");

    let codex_models = json!([{
        "id": "model",
        "type": "select",
        "currentValue": "gpt-6-astra",
        "options": [
            { "value": "gpt-6-astra", "name": "GPT-6 Astra" },
            { "value": "gpt-5.6-sol", "name": "GPT-5.6 Sol" }
        ]
    }]);
    core.workspaces()
        .note_config_options("codex", &codex_models, &ModelPick::default());

    for (plan, tier) in [
        ("plus", "Plus"),
        ("pro", "Pro"),
        ("team", "Team"),
        ("enterprise", "Enterprise"),
    ] {
        let acct_dir = tempfile::tempdir().expect("paid codex dir");
        let acct_path = acct_dir.path().to_str().unwrap().to_owned();
        usage::remember(
            "codex",
            Some(&acct_path),
            Usage {
                provider: "codex".into(),
                plan: Some(plan.into()),
                tier: Some(tier.into()),
                windows: vec![UsageWindow {
                    label: "5h".into(),
                    scope: None,
                    used_percent: 25.0,
                    resets_at: None,
                    window_minutes: Some(300),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        );
        let launcher = Launcher {
            id: format!("codex-{plan}"),
            label: format!("Codex {tier}"),
            agent: crate::launch::AgentSpec {
                provider: "codex".into(),
                executable_path: None,
                config_path: Some(acct_path.clone()),
                environment_keys: Vec::new(),
            },
            permission_mode: Default::default(),
            program: None,
            status: Some(AgentStatus::Ready {
                account: Some("subscription".into()),
            }),
        };
        core.workspaces().set_launchers(vec![launcher]);

        let catalog = for_chief(&core, project_dir.path());
        let can_start_ctx = catalog
            .static_contexts
            .iter()
            .find(|ctx| ctx.uri == "sikemux://for-agent/can-start")
            .expect("can-start context");
        assert!(
            can_start_ctx.text.contains("- codex (plan): gpt-6-astra"),
            "paid plan {plan} should advertise codex: {}",
            can_start_ctx.text
        );
        let role_ctx = catalog
            .static_contexts
            .iter()
            .find(|ctx| ctx.uri == "sikemux://for-agent/role-routing")
            .expect("role-routing context");
        assert!(
            role_ctx.text.contains("codex"),
            "paid plan {plan} should remain in role-routing: {}",
            role_ctx.text
        );
        let room = catalog
            .rooms
            .iter()
            .find(|room| room.cli == "codex")
            .expect("paid codex quota room");
        assert!(
            room.summary.starts_with(&format!("{tier}: 5h 75% left")),
            "{}",
            room.summary
        );
        assert_eq!(status_here(&core).cli_room("codex"), Some(75));

        let tool_codex = for_tool(&core, project_dir.path(), "codex").expect("paid codex models");
        assert_eq!(tool_codex["billing"], "plan");
        assert!(tool_codex["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.as_str().is_some_and(|s| s.starts_with("gpt-6-astra"))));

        usage::forget("codex", Some(&acct_path));
    }

    // API-key Codex remains eligible even if a stale Free reading existed earlier,
    // including across `with_quota` and `role_routing::resolve`.
    let key_dir = tempfile::tempdir().expect("api key dir");
    let key_path = key_dir.path().to_str().unwrap().to_owned();
    std::fs::write(
        key_dir.path().join("auth.json"),
        r#"{"OPENAI_API_KEY":"sk-test","tokens":null}"#,
    )
    .expect("write api key auth.json");
    usage::remember(
        "codex",
        Some(&key_path),
        Usage {
            provider: "codex".into(),
            plan: Some("free".into()),
            tier: Some("Free".into()),
            windows: vec![UsageWindow {
                label: "30d".into(),
                scope: None,
                used_percent: 0.0,
                resets_at: None,
                window_minutes: Some(43_200),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    crate::agent_accounts::status::remember(
        "codex",
        Some(&key_path),
        AgentStatus::Ready {
            account: Some("apiKey".into()),
        },
    );
    let api_book = sikemux_view::agent_accounts::Book {
        profiles: vec![sikemux_view::agent_accounts::Profile {
            id: "codex-api".into(),
            name: "Codex API".into(),
            provider: "codex".into(),
            accent: String::new(),
            executable_path: None,
            config_path: Some(key_path.clone()),
            environment_keys: Vec::new(),
        }],
        projects: std::collections::BTreeMap::from([(
            project_dir.path().to_string_lossy().into_owned(),
            vec!["codex-api".into()],
        )]),
        ..Default::default()
    };
    core.workspaces()
        .set_accounts(api_book.clone())
        .expect("set api-key book");
    let api_key_launcher = Launcher {
        id: "codex-api".into(),
        label: "Codex API".into(),
        agent: crate::launch::AgentSpec {
            provider: "codex".into(),
            executable_path: None,
            config_path: Some(key_path.clone()),
            environment_keys: Vec::new(),
        },
        permission_mode: Default::default(),
        program: None,
        status: Some(AgentStatus::Ready {
            account: Some("apiKey".into()),
        }),
    };
    core.workspaces().set_launchers(vec![api_key_launcher]);

    let placed = crate::server::agent_accounts::with_quota(
        &api_book,
        "codex",
        &crate::server::agent_accounts::Placing {
            model: Some("gpt-6-astra".into()),
            person: false,
            cwd: Some(project_dir.path().to_path_buf()),
        },
    )
    .expect("apiKey codex with stale Free reading should pass with_quota");
    assert_eq!(placed.id, "codex-api");

    let project_key = core.workspaces().project_of(project_dir.path());
    let resolved = crate::server::role_routing::resolve(
        &core,
        crate::server::role_routing::RoleRequest {
            project: &project_key,
            cwd: project_dir.path(),
            role: "deep",
            lead_cli: None,
            explicit_cli: None,
            explicit_model: None,
            explicit_effort: None,
            explicit_provider: None,
        },
    )
    .expect("apiKey codex with stale Free reading should resolve role routing");
    assert_eq!(resolved.cli, "codex");

    let catalog = for_chief(&core, project_dir.path());
    let can_start_ctx = catalog
        .static_contexts
        .iter()
        .find(|ctx| ctx.uri == "sikemux://for-agent/can-start")
        .expect("can-start context for apiKey codex");
    assert!(
        can_start_ctx.text.contains("- codex (paid per token):")
            && can_start_ctx.text.contains("gpt-6-astra"),
        "{}",
        can_start_ctx.text
    );
    assert_eq!(status_here(&core).cli_room("codex"), Some(100));
    let tool_codex = for_tool(&core, project_dir.path(), "codex").expect("apiKey codex models");
    assert_eq!(tool_codex["billing"], "paid per token");

    // Mixed accounts (one Free + one Pro): only Pro is counted in room and hosts clis.
    let free_dir = tempfile::tempdir().expect("mixed free dir");
    let pro_dir = tempfile::tempdir().expect("mixed pro dir");
    let free_path = free_dir.path().to_str().unwrap().to_owned();
    let pro_path = pro_dir.path().to_str().unwrap().to_owned();
    usage::remember(
        "codex",
        Some(&free_path),
        Usage {
            provider: "codex".into(),
            plan: Some("free".into()),
            tier: Some("Free".into()),
            windows: vec![UsageWindow {
                label: "30d".into(),
                scope: None,
                used_percent: 0.0,
                resets_at: None,
                window_minutes: Some(43_200),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    usage::remember(
        "codex",
        Some(&pro_path),
        Usage {
            provider: "codex".into(),
            plan: Some("pro".into()),
            tier: Some("Pro".into()),
            windows: vec![UsageWindow {
                label: "5h".into(),
                scope: None,
                used_percent: 40.0,
                resets_at: None,
                window_minutes: Some(300),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    let make = |id: &str, path: String| Launcher {
        id: id.into(),
        label: id.into(),
        agent: crate::launch::AgentSpec {
            provider: "codex".into(),
            executable_path: None,
            config_path: Some(path),
            environment_keys: Vec::new(),
        },
        permission_mode: Default::default(),
        program: None,
        status: Some(AgentStatus::Ready {
            account: Some("subscription".into()),
        }),
    };
    let mixed = vec![
        make("codex-free", free_path.clone()),
        make("codex-pro", pro_path.clone()),
    ];
    let (billing, room, levels) = billing_and_room("codex", &mixed, epoch_ms());
    assert!(billing == Billing::Plan);
    assert_eq!(levels.len(), 1);
    assert_eq!(room.as_deref(), Some("Pro: 5h 60% left"));
    core.workspaces().set_launchers(mixed);
    assert_eq!(status_here(&core).cli_room("codex"), Some(60));

    usage::forget("codex", Some(&key_path));
    crate::agent_accounts::status::forget(Some("codex"), Some(&key_path));
    usage::forget("codex", Some(&free_path));
    usage::forget("codex", Some(&pro_path));
}

#[test]
fn custom_provider_route_on_free_codex_still_picks_launcher() {
    use crate::agent_accounts::usage::UsageWindow;
    use crate::server::role_routing::{pick_launcher_for_role, ResolvedRole};
    use crate::server::workspace::Launcher;
    use crate::server::ServerCore;

    let data_dir = tempfile::tempdir().expect("data dir");
    let project_dir = tempfile::tempdir().expect("project dir");
    let free_dir = tempfile::tempdir().expect("free codex dir");
    let free_path = free_dir.path().to_str().unwrap().to_owned();

    let core = Core::new(Default::default(), Some(data_dir.path())).expect("core");
    usage::remember(
        "codex",
        Some(&free_path),
        Usage {
            provider: "codex".into(),
            plan: Some("free".into()),
            tier: Some("Free".into()),
            windows: vec![UsageWindow {
                label: "30d".into(),
                scope: None,
                used_percent: 0.0,
                resets_at: None,
                window_minutes: Some(43_200),
            }],
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    let launcher = Launcher {
        id: "codex-free".into(),
        label: "Codex Free".into(),
        agent: crate::launch::AgentSpec {
            provider: "codex".into(),
            executable_path: Some("/bin/sh".into()),
            config_path: Some(free_path.clone()),
            environment_keys: Vec::new(),
        },
        permission_mode: Default::default(),
        program: Some("/bin/sh".into()),
        status: Some(AgentStatus::Ready {
            account: Some("subscription".into()),
        }),
    };
    core.workspaces().set_launchers(vec![launcher]);

    let first_party = ResolvedRole {
        role: "deep".into(),
        cli: "codex".into(),
        model: Some("gpt-6-astra".into()),
        effort: None,
        provider: None,
        routed_because: "test".into(),
        failover_from: None,
    };
    assert_eq!(
        pick_launcher_for_role(&core, project_dir.path(), &first_party),
        None
    );

    let custom_provider = ResolvedRole {
        provider: Some("openrouter".into()),
        ..first_party
    };
    assert_eq!(
        pick_launcher_for_role(&core, project_dir.path(), &custom_provider).as_deref(),
        Some("codex-free")
    );

    usage::forget("codex", Some(&free_path));
}

#[test]
fn api_key_and_blank_plan_edge_cases_for_unpaid_free_plan() {
    use crate::agent_accounts::status::{self, AccountStatus, Checked};
    use crate::agent_accounts::{is_api_key_account, is_unpaid_free_plan};

    // 1. Checked status with `apiKey` or `api_key` overrides stale Free reading.
    for kind in ["apiKey", "api_key"] {
        let dir = tempfile::tempdir().expect("api status dir");
        let path = dir.path().to_str().unwrap().to_owned();
        usage::remember(
            "codex",
            Some(&path),
            Usage {
                provider: "codex".into(),
                plan: Some("free".into()),
                tier: Some("Free".into()),
                windows: Vec::new(),
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        );
        status::remember(
            "codex",
            Some(&path),
            AgentStatus::Ready {
                account: Some(kind.into()),
            },
        );
        assert!(is_api_key_account("codex", Some(&path), None));
        assert!(!is_unpaid_free_plan("codex", Some(&path), None));
        usage::forget("codex", Some(&path));
        status::forget(Some("codex"), Some(&path));
    }

    // 2. Claude raw `method: "api_key"` is treated as API-key billing even if plan says `claude_free`.
    let claude_dir = tempfile::tempdir().expect("claude api_key dir");
    let claude_path = claude_dir.path().to_str().unwrap().to_owned();
    let claude_account = AccountStatus {
        signed_in: true,
        plan: Some("claude_free".into()),
        method: Some("api_key".into()),
        ..Default::default()
    };
    assert!(!claude_account.is_unpaid_free_plan("claude"));
    status::keep(
        "claude",
        Some(&claude_path),
        &Checked {
            status: AgentStatus::Ready { account: None },
            account: Some(Ok(claude_account)),
        },
        status::generation(),
    );
    assert!(is_api_key_account("claude", Some(&claude_path), None));
    assert!(!is_unpaid_free_plan("claude", Some(&claude_path), None));
    status::forget(Some("claude"), Some(&claude_path));

    // 3. Blank/whitespace `usage.plan` falls back to `usage.tier`, and blank both fall back to `status::known`.
    let blank_plan_dir = tempfile::tempdir().expect("blank plan dir");
    let blank_plan_path = blank_plan_dir.path().to_str().unwrap().to_owned();
    let usage_blank_plan = Usage {
        provider: "codex".into(),
        plan: Some("   ".into()),
        tier: Some("Free".into()),
        windows: Vec::new(),
        unavailable_reason: None,
        resets: None,
        light: false,
    };
    assert!(usage_blank_plan.is_unpaid_free_plan());
    usage::remember("codex", Some(&blank_plan_path), usage_blank_plan);
    assert!(is_unpaid_free_plan("codex", Some(&blank_plan_path), None));
    usage::forget("codex", Some(&blank_plan_path));

    let blank_both_dir = tempfile::tempdir().expect("blank both dir");
    let blank_both_path = blank_both_dir.path().to_str().unwrap().to_owned();
    usage::remember(
        "codex",
        Some(&blank_both_path),
        Usage {
            provider: "codex".into(),
            plan: Some(" ".into()),
            tier: Some(String::new()),
            windows: Vec::new(),
            unavailable_reason: None,
            resets: None,
            light: false,
        },
    );
    status::keep(
        "codex",
        Some(&blank_both_path),
        &Checked {
            status: AgentStatus::Ready {
                account: Some("subscription".into()),
            },
            account: Some(Ok(AccountStatus {
                signed_in: true,
                plan: Some("free".into()),
                method: Some("subscription".into()),
                ..Default::default()
            })),
        },
        status::generation(),
    );
    assert!(is_unpaid_free_plan("codex", Some(&blank_both_path), None));
    usage::forget("codex", Some(&blank_both_path));
    status::forget(Some("codex"), Some(&blank_both_path));
}
