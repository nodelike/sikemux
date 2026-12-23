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
    assert!(text.contains("agent_list with models:"));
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
            plan: Some("free".into()),
            tier: Some("Free".into()),
            windows: vec![UsageWindow {
                label: "30d".into(),
                scope: None,
                used_percent: 100.0,
                resets_at: None,
                window_minutes: Some(43_200),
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
        "Remaining quota (% left; 100% = full room, 0% = exhausted): claude: Ultra: 7d 0% left (exhausted, resets 3h) | codex: Free: 30d 0% left (exhausted) | antigravity: 5h 100% left, 7d 99% left"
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
