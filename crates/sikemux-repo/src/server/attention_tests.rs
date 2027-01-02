use super::*;

fn kernel() -> AttentionKernel {
    let activity = Arc::new(ActivityLog::new(None));
    AttentionKernel::new(None, activity)
}

#[test]
fn dev_or_ops_plugin_matching_strips_prefixes() {
    assert!(is_dev_or_ops_plugin("mcp.confluence"));
    assert!(is_dev_or_ops_plugin("confluence"));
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
