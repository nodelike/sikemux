use super::*;
use sikemux_view::memory::Learned;

fn learned(at: u64) -> Learned {
    Learned {
        agent: None,
        name: None,
        feed: None,
        turn: None,
        at,
        with: None,
        person: Some("Kishore".to_owned()),
    }
}

fn rule(id: u64, sync_id: &str, text: &str, at: u64) -> MemoryRule {
    MemoryRule {
        id,
        text: text.to_owned(),
        sensitive: false,
        learned: learned(at),
        was: None,
        moved: None,
        pinned: true,
        supersedes: None,
        superseded_by: None,
        sync_id: Some(sync_id.to_owned()),
        updated_at: Some(at),
        anchored_paths: Vec::new(),
        anchored_sha: None,
        stale: None,
    }
}

fn fact(id: u64, sync_id: &str, text: &str, at: u64) -> Knowledge {
    Knowledge {
        id,
        text: text.to_owned(),
        about: Vec::new(),
        sensitive: true,
        check: None,
        learned: learned(at),
        was: None,
        checked: None,
        stale: None,
        moved: None,
        pinned: true,
        supersedes: None,
        superseded_by: None,
        sync_id: Some(sync_id.to_owned()),
        updated_at: Some(at),
        anchored_paths: Vec::new(),
        anchored_sha: None,
    }
}

#[test]
fn offline_edits_and_tombstones_merge_without_numeric_id_collisions() {
    let now = 10_000;
    let mut mac_a = State::default();
    let mut proj_a = Held::new("proj-a", Store::Project);
    proj_a.next = 10;
    mac_a.held.insert("proj-a".to_owned(), proj_a);
    let mut pers_a = Held::new(PERSONAL, Store::Personal);
    pers_a.next = 12;
    pers_a
        .rules
        .push(rule(10, "uuid-1", "Use Gemini 4 Neon for reviews.", 1_000));
    pers_a
        .knowledge
        .push(fact(11, "uuid-2", "Work email: dev@example.com", 2_000));
    mac_a.held.insert(PERSONAL.to_owned(), pers_a);

    let mut mac_b = State::default();
    let mut proj_b = Held::new("proj-b", Store::Project);
    proj_b.next = 50;
    mac_b.held.insert("proj-b".to_owned(), proj_b);
    let mut pers_b = Held::new(PERSONAL, Store::Personal);
    pers_b.next = 51;
    // Same numeric id (10) could have existed in proj_b; personal rule uses uuid-3.
    pers_b
        .rules
        .push(rule(50, "uuid-3", "Keep responses terse.", 3_000));
    mac_b.held.insert(PERSONAL.to_owned(), pers_b);

    // Step 1: Mac A pushes to empty account.
    let mut cloud: BTreeMap<String, SyncDoc> = BTreeMap::new();
    let out_a = merge_personal_state(&mut mac_a, cloud.clone(), now);
    for (sid, doc) in out_a.writes {
        cloud.insert(sid, doc);
    }
    assert_eq!(cloud.len(), 2);

    // Step 2: Mac B syncs — pulls uuid-1 and uuid-2 with non-colliding IDs (>= 51) and pushes uuid-3.
    let out_b = merge_personal_state(&mut mac_b, cloud.clone(), now);
    assert!(out_b.local_changed);
    for (sid, doc) in out_b.writes {
        cloud.insert(sid, doc);
    }
    let pers_b = &mac_b.held[PERSONAL];
    assert_eq!(pers_b.rules.len(), 2);
    assert_eq!(pers_b.knowledge.len(), 1);
    let ids: HashSet<u64> = pers_b
        .rules
        .iter()
        .map(|r| r.id)
        .chain(pers_b.knowledge.iter().map(|k| k.id))
        .collect();
    assert_eq!(ids.len(), 3, "every local numeric ID must be unique");
    assert!(
        ids.iter().all(|id| *id >= 50),
        "never collides with proj-b IDs"
    );

    // Step 3: Mac A edits uuid-1 newer (t=4000) and retires uuid-2 (tombstone at t=4500) offline.
    {
        let pers_a = mac_a.held.get_mut(PERSONAL).unwrap();
        pers_a.rules[0].text = "Always use Gemini 4 Neon for reviews and audits.".to_owned();
        pers_a.rules[0].updated_at = Some(4_000);
        pers_a.knowledge.clear();
        pers_a.tombstones.insert("uuid-2".to_owned(), 4_500);
    }
    let out_a2 = merge_personal_state(&mut mac_a, cloud.clone(), now);
    for (sid, doc) in out_a2.writes {
        cloud.insert(sid, doc);
    }

    // Step 4: Mac B syncs — receives uuid-1 edit keeping its local ID, deletes uuid-2, stays convergent.
    let before_uuid1_id = mac_b.held[PERSONAL]
        .rules
        .iter()
        .find(|r| r.sync_id.as_deref() == Some("uuid-1"))
        .unwrap()
        .id;
    let out_b2 = merge_personal_state(&mut mac_b, cloud.clone(), now);
    assert!(out_b2.local_changed);
    assert!(out_b2.writes.is_empty(), "converged with no extra writes");
    let pers_b = &mac_b.held[PERSONAL];
    let uuid1 = pers_b
        .rules
        .iter()
        .find(|r| r.sync_id.as_deref() == Some("uuid-1"))
        .unwrap();
    assert_eq!(
        uuid1.id, before_uuid1_id,
        "existing local ID preserved on edit"
    );
    assert_eq!(
        uuid1.text,
        "Always use Gemini 4 Neon for reviews and audits."
    );
    assert!(
        pers_b.knowledge.is_empty(),
        "tombstone deleted uuid-2 on Mac B"
    );
    assert_eq!(pers_b.tombstones.get("uuid-2"), Some(&4_500));

    // Step 5: Mac A also has uuid-3 now and another sync round is a clean no-op.
    assert_eq!(mac_a.held[PERSONAL].rules.len(), 2);
    let noop = merge_personal_state(&mut mac_a, cloud, now);
    assert!(!noop.local_changed);
    assert!(noop.writes.is_empty());
}
