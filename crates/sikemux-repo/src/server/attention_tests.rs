use super::*;

fn kernel() -> AttentionKernel {
    let activity = Arc::new(ActivityLog::new(None));
    AttentionKernel::new(None, activity)
}

#[test]
fn under_cap_sends_are_not_bundled_and_over_cap_sends_bundle() {
    let attention = kernel();
    let mut policy = attention.policy();
    policy.outbound_rules = vec![OutboundBudgetRule {
        id: "slack-digest".into(),
        scope: OutboundScope::Channel,
        target_pattern: "slack:*".into(),
        max_sends: 3,
        window_secs: 3600,
        bundle_window_secs: Some(30 * 60),
        release_cooldown_secs: None,
        overflow: OverflowMode::BundleIntoDigest,
    }];
    attention.set_policy(policy);

    let now = 1_700_000_000_000u64;
    let cand = OutboundCandidate {
        plugin: "mcp.slack".into(),
        tool: "slack_send_message".into(),
        scope: OutboundScope::Channel,
        target: "channel:mcp.slack:#general".into(),
        display_target: "mcp.slack (#general)".into(),
        summary: "mcp.slack.send_message".into(),
        agent_id: "agent-1".into(),
        project: "/repo".into(),
    };

    for i in 0..3 {
        assert!(
            matches!(
                attention.check_outbound(&cand, now + i * 1000),
                OutboundDecision::Allow
            ),
            "send #{} under max_sends=3 must be allowed, not bundled",
            i + 1
        );
        attention.record_send(OutboundSendRecord {
            at: now + i * 1000,
            plugin: cand.plugin.clone(),
            tool: cand.tool.clone(),
            scope: cand.scope,
            target: cand.target.clone(),
            agent_id: cand.agent_id.clone(),
            project: cand.project.clone(),
        });
    }

    assert!(matches!(
        attention.check_outbound(&cand, now + 10_000),
        OutboundDecision::Bundle { .. }
    ));
}

#[test]
fn pattern_match_score_matches_per_channel_and_per_recipient_rules() {
    assert!(is_dev_or_ops_plugin("mcp.confluence"));
    assert!(is_dev_or_ops_plugin("confluence"));

    let slack_target = "channel:mcp.slack:#alerts-prod";
    let wildcard = pattern_match_score("slack:*", "mcp.slack", slack_target).unwrap();
    let prefix = pattern_match_score("slack:#alerts*", "mcp.slack", slack_target).unwrap();
    let exact = pattern_match_score("slack:#alerts-prod", "mcp.slack", slack_target).unwrap();
    assert!(exact > prefix && prefix > wildcard);
    assert!(pattern_match_score("slack:#other", "mcp.slack", slack_target).is_none());

    let gmail_target = "recipient:mcp.gmail:abc123def456";
    let email_wild = pattern_match_score("email:*", "mcp.gmail", gmail_target).unwrap();
    let email_exact = pattern_match_score("email:abc123def456", "mcp.gmail", gmail_target).unwrap();
    let gmail_exact = pattern_match_score("gmail:abc123def456", "mcp.gmail", gmail_target).unwrap();
    assert!(email_exact > email_wild);
    assert!(gmail_exact > email_wild);
}

#[test]
fn bundle_helpers_keep_until_removed_and_report_due() {
    let attention = kernel();
    let shown = BundledOutbound {
        id: "b1".into(),
        plugin: "mcp.slack".into(),
        tool: "slack_send_message".into(),
        scope: OutboundScope::Channel,
        target: "channel:mcp.slack:#general".into(),
        summary: "hello".into(),
        agent_id: "a1".into(),
        project: "/repo".into(),
        at: 1000,
        release_at: 2000,
    };
    attention.queue_bundle(StoredBundle {
        shown,
        arguments: serde_json::json!({ "channel": "#general", "text": "hello" }),
        caller_agent: Some("@Agent".into()),
    });
    assert!(attention.get_bundle("b1").is_some());
    assert!(attention.due_bundles(1500).is_empty());
    assert_eq!(attention.due_bundles(2000).len(), 1);
    attention.defer_bundle("b1", 5000);
    assert!(attention.due_bundles(2000).is_empty());
    assert_eq!(attention.next_bundle_release_at(), Some(5000));
    assert!(attention.remove_bundle("b1").is_some());
    assert!(attention.get_bundle("b1").is_none());
}

#[test]
fn taste_asks_deliver_immediately_until_daily_cap_or_batch_all_mode() {
    let attention = kernel();
    let mut policy = attention.policy();
    policy.quiet_hours_enabled = false;
    policy.daily_taste_cap = 12;
    policy.batch_all_taste_asks = false;
    attention.set_policy(policy.clone());

    let now = 1_700_000_000_000u64;
    let call: PersonCall = serde_json::from_value(serde_json::json!({
        "id": "c1",
        "project": "/repo",
        "kind": "taste",
        "asker": { "agentId": "a1", "name": "Agent", "cli": "claude" },
        "question": "Pick a color",
        "options": [],
        "canHandBack": false,
        "raisedAt": now,
        "state": "open"
    }))
    .unwrap();

    let (lane, release) = attention.classify_call(&call, 0, now);
    assert_eq!(lane, AttentionLane::Immediate);
    assert_eq!(release, None);
    assert!(attention.allows_push(&call, 0, now));

    let (lane_at_cap, release_at_cap) = attention.classify_call(&call, 12, now);
    assert_eq!(lane_at_cap, AttentionLane::DecisionDeck);
    assert!(release_at_cap.is_some());
    assert!(!attention.allows_push(&call, 12, now));

    policy.batch_all_taste_asks = true;
    attention.set_policy(policy);
    let (lane_batched, release_batched) = attention.classify_call(&call, 0, now);
    assert_eq!(lane_batched, AttentionLane::DecisionDeck);
    assert!(release_batched.is_some());
    assert!(!attention.allows_push(&call, 0, now));
}

#[test]
fn outbound_budget_toggle_and_empty_rules_persist_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let activity = Arc::new(ActivityLog::new(None));
    let attention = AttentionKernel::new(Some(dir.path()), Arc::clone(&activity));
    let now = 1_700_000_000_000u64;
    let cand = OutboundCandidate {
        plugin: "mcp.gmail".into(),
        tool: "gmail_send_email".into(),
        scope: OutboundScope::Recipient,
        target: "recipient:mcp.gmail:abc123def456".into(),
        display_target: "mcp.gmail recipient (example.com)".into(),
        summary: "hello".into(),
        agent_id: "a1".into(),
        project: "/repo".into(),
    };
    for i in 0..5 {
        attention.record_send(OutboundSendRecord {
            at: now + i * 1000,
            plugin: cand.plugin.clone(),
            tool: cand.tool.clone(),
            scope: cand.scope,
            target: cand.target.clone(),
            agent_id: cand.agent_id.clone(),
            project: cand.project.clone(),
        });
    }
    assert!(matches!(
        attention.check_outbound(&cand, now + 10_000),
        OutboundDecision::Hold { limit: 5, .. }
    ));

    let mut policy = attention.policy();
    policy.outbound_budget_enabled = false;
    attention.set_policy(policy);
    assert!(matches!(
        attention.check_outbound(&cand, now + 10_000),
        OutboundDecision::Allow
    ));

    let mut cleared = attention.policy();
    cleared.outbound_budget_enabled = true;
    cleared.outbound_rules.clear();
    attention.set_policy(cleared);

    let reloaded = AttentionKernel::new(Some(dir.path()), activity);
    assert!(reloaded.policy().outbound_rules.is_empty());
    assert!(matches!(
        reloaded.check_outbound(&cand, now + 10_000),
        OutboundDecision::Allow
    ));
}
