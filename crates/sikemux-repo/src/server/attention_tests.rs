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

fn taste_call(id: &str, raised_at: u64) -> PersonCall {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "project": "/repo",
        "kind": "taste",
        "asker": { "agentId": "a1", "name": "Agent", "cli": "claude" },
        "question": format!("Pick option for {id}"),
        "options": [],
        "canHandBack": false,
        "raisedAt": raised_at,
        "state": "open"
    }))
    .unwrap()
}

fn classify_all(attention: &AttentionKernel, calls: &mut [PersonCall], taste_today: u32, now: u64) {
    for call in calls {
        let (lane, deck_release_at) = attention.classify_call(call, taste_today, now);
        call.lane = lane;
        call.deck_release_at = deck_release_at;
    }
}

#[test]
fn snapshot_counts_only_held_deck_asks_across_flush_delivery_and_quiet_hours() {
    let attention = kernel();
    let now = 1_700_000_000_000u64;
    let midnight = local_midnight_ms(now);
    let cur_min = ((now - midnight) / 60_000) as u16;
    let future_window = (cur_min + 180) % 1440;

    let mut policy = attention.policy();
    policy.quiet_hours_enabled = false;
    policy.batch_all_taste_asks = true;
    policy.deck_windows_min = vec![future_window];
    attention.set_policy(policy.clone());

    let mut calls = vec![taste_call("c1", now), taste_call("c2", now)];
    classify_all(&attention, &mut calls, 0, now);
    assert!(calls.iter().all(is_deck_queued));
    assert_eq!(
        attention.snapshot(&calls, 0, (0, 0, 0), 0, now).deck_queued,
        2
    );

    // Once the scheduled deck window passes naturally, already-delivered asks are no longer queued.
    let after_window = calls[0].deck_release_at.unwrap() + 60_000;
    classify_all(&attention, &mut calls, 0, after_window);
    assert!(calls.iter().all(|c| !is_deck_queued(c)));
    assert_eq!(
        attention
            .snapshot(&calls, 0, (0, 0, 0), 0, after_window)
            .deck_queued,
        0
    );
    assert!(attention.allows_push(&calls[0], 0, after_window));

    // Flushing clears deck_queued immediately and allows pushes outside quiet hours.
    classify_all(&attention, &mut calls, 0, now);
    assert_eq!(
        attention.snapshot(&calls, 0, (0, 0, 0), 0, now).deck_queued,
        2
    );
    attention.flush_deck_through(now);
    classify_all(&attention, &mut calls, 0, now);
    assert!(calls.iter().all(|c| !is_deck_queued(c)));
    assert_eq!(
        attention.snapshot(&calls, 0, (0, 0, 0), 0, now).deck_queued,
        0
    );
    assert!(attention.allows_push(&calls[0], 0, now));

    // Quiet hours still hold push notifications even after a deck flush, while deck_queued stays 0.
    policy.quiet_hours_enabled = true;
    policy.quiet_hours_start_min = cur_min;
    policy.quiet_hours_end_min = (cur_min + 60) % 1440;
    attention.set_policy(policy.clone());
    assert!(attention.is_quiet_at(now));
    classify_all(&attention, &mut calls, 0, now);
    assert_eq!(
        attention.snapshot(&calls, 0, (0, 0, 0), 0, now).deck_queued,
        0
    );
    assert!(!attention.allows_push(&calls[0], 0, now));

    // Over daily cap with empty deck windows still holds asks until flushed.
    policy.quiet_hours_enabled = false;
    policy.batch_all_taste_asks = false;
    policy.daily_taste_cap = 2;
    policy.deck_windows_min.clear();
    attention.set_policy(policy);
    let mut cap_calls = vec![taste_call("c3", now + 1000)];
    classify_all(&attention, &mut cap_calls, 2, now + 1000);
    assert_eq!(
        attention
            .snapshot(&cap_calls, 2, (0, 0, 0), 0, now + 1000)
            .deck_queued,
        1
    );
    assert!(!attention.allows_push(&cap_calls[0], 2, now + 1000));
    attention.flush_deck_through(now + 1000);
    classify_all(&attention, &mut cap_calls, 2, now + 1000);
    assert_eq!(
        attention
            .snapshot(&cap_calls, 2, (0, 0, 0), 0, now + 1000)
            .deck_queued,
        0
    );
    assert!(attention.allows_push(&cap_calls[0], 2, now + 1000));
}
