use super::*;

#[test]
fn compressed_pages_index_backfill_and_sweep_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let pages = dir.path().join(crate::pages::FOLDER);
    let source = dir.path().join("report.html");
    std::fs::write(&source, "<!doctype html><p>hello compressed world</p>").unwrap();

    let published = crate::pages::publish(&pages, &source, "Compressed").unwrap();
    assert!(crate::pages::compressed_file(&pages, &published.id).is_file());

    let index = PageIndex::new(Some(dir.path()));
    index.backfill(&pages).unwrap();
    let listed = index.list(&[], None, &HashSet::new(), 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, published.id);
    assert_eq!(listed[0].title, "Compressed");

    // Age the page past PAGE_STAYS_MS and sweep it away.
    index
        .with(|conn| {
            conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&published.id])
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
    assert!(changed);
    assert!(removed_files);
    assert!(crate::pages::page_file(&pages, &published.id).is_none());
    assert!(index
        .list(&[], None, &HashSet::new(), 10)
        .unwrap()
        .is_empty());
}

#[test]
fn page_list_finds_pinned_page_by_id_and_preserves_latest_version() {
    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));
    let v1_id = "11111111111111111111111111111111".to_owned();
    let v2_id = "3626a1c01bc04badb3b02e69eb3af812".to_owned();
    let other_id = "22222222222222222222222222222222".to_owned();

    index
        .add(&Shown {
            id: v1_id.clone(),
            title: "Multiplayer Multi-Agent Scale Benchmark".into(),
            project: "/proj/sikemux".into(),
            agent: "agent-higuchi".into(),
            name: "Higuchi".into(),
            ask: None,
        })
        .unwrap();
    index.pin(&v1_id, true).unwrap();
    index
        .add(&Shown {
            id: v2_id.clone(),
            title: "Multiplayer Multi-Agent Scale Benchmark".into(),
            project: "/proj/sikemux".into(),
            agent: "agent-higuchi".into(),
            name: "Higuchi".into(),
            ask: None,
        })
        .unwrap();
    index
        .add(&Shown {
            id: other_id,
            title: "Digest 30 Nov".into(),
            project: "/proj/sikemux".into(),
            agent: "agent-mami".into(),
            name: "Mami".into(),
            ask: None,
        })
        .unwrap();

    let by_latest_id = index
        .list(
            std::slice::from_ref(&v2_id),
            Some("/proj/sikemux"),
            &HashSet::new(),
            10,
        )
        .unwrap();
    assert_eq!(by_latest_id.len(), 1);
    assert_eq!(by_latest_id[0].id, v2_id);
    assert!(by_latest_id[0].pinned);
    assert_eq!(by_latest_id[0].versions, 2);

    let by_older_id = index
        .list(&[v1_id], Some("/proj/sikemux"), &HashSet::new(), 10)
        .unwrap();
    assert_eq!(by_older_id.len(), 1);
    assert_eq!(by_older_id[0].id, v2_id);
}

#[test]
fn version_ordinals_and_versions_list_track_each_snapshot_accurately() {
    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));
    let v1_id = "11111111111111111111111111111111".to_owned();
    let v2_id = "22222222222222222222222222222222".to_owned();
    let v3_id = "33333333333333333333333333333333".to_owned();
    let other_id = "44444444444444444444444444444444".to_owned();

    for (id, title) in [
        (&v1_id, "Architecture Plan"),
        (&v2_id, "Architecture Plan"),
        (&v3_id, "Architecture Plan"),
        (&other_id, "Unrelated Spec"),
    ] {
        index
            .add(&Shown {
                id: id.clone(),
                title: title.into(),
                project: "/proj/sikemux".into(),
                agent: "agent-pairin".into(),
                name: "Pairin".into(),
                ask: None,
            })
            .unwrap();
    }

    let open = HashSet::new();
    let p1 = index.get(&v1_id, &open).unwrap().unwrap();
    let p2 = index.get(&v2_id, &open).unwrap().unwrap();
    let p3 = index.get(&v3_id, &open).unwrap().unwrap();
    assert_eq!(
        (p1.version, p1.versions, p1.latest_id.as_str()),
        (1, 3, v3_id.as_str())
    );
    assert_eq!(
        (p2.version, p2.versions, p2.latest_id.as_str()),
        (2, 3, v3_id.as_str())
    );
    assert_eq!(
        (p3.version, p3.versions, p3.latest_id.as_str()),
        (3, 3, v3_id.as_str())
    );

    let listed = index
        .list(&["Architecture".into()], Some("/proj/sikemux"), &open, 10)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, v3_id);
    assert_eq!(listed[0].version, 3);
    assert_eq!(listed[0].versions, 3);
    assert_eq!(listed[0].latest_id, v3_id);

    let group_from_v1 = index.versions(&v1_id, &open).unwrap().unwrap();
    let group_from_v3 = index.versions(&v3_id, &open).unwrap().unwrap();
    assert_eq!(group_from_v1, group_from_v3);
    assert_eq!(group_from_v1.latest_id, v3_id);
    let summary: Vec<(&str, u64, bool)> = group_from_v1
        .versions
        .iter()
        .map(|entry| (entry.id.as_str(), entry.version, entry.is_latest))
        .collect();
    assert_eq!(
        summary,
        vec![
            (v3_id.as_str(), 3, true),
            (v2_id.as_str(), 2, false),
            (v1_id.as_str(), 1, false),
        ]
    );
}

#[test]
fn group_linked_retention_keeps_old_versions_while_latest_lives_and_purges_group_together() {
    let dir = tempfile::tempdir().unwrap();
    let pages = dir.path().join(crate::pages::FOLDER);
    let src = dir.path().join("plan.html");
    std::fs::write(&src, "<p>v1 body</p>").unwrap();
    let v1 = crate::pages::publish(&pages, &src, "Release Plan").unwrap();
    std::fs::write(&src, "<p>v2 body</p>").unwrap();
    let v2 = crate::pages::publish(&pages, &src, "Release Plan").unwrap();

    let index = PageIndex::new(Some(dir.path()));
    for id in [&v1.id, &v2.id] {
        index
            .add(&Shown {
                id: id.clone(),
                title: "Release Plan".into(),
                project: "/proj/sikemux".into(),
                agent: "agent-pairin".into(),
                name: "Pairin".into(),
                ask: None,
            })
            .unwrap();
    }

    // Expire v1 only while v2 is still active: v1 must stay alive with its group.
    index
        .with(|conn| {
            conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&v1.id])
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
    assert!(!changed);
    assert!(!removed_files);
    assert!(crate::pages::page_file(&pages, &v1.id).is_some());
    assert!(crate::pages::page_file(&pages, &v2.id).is_some());
    assert_eq!(
        index
            .versions(&v2.id, &HashSet::new())
            .unwrap()
            .unwrap()
            .versions
            .len(),
        2
    );

    // Once v2 also expires, the whole group is purged together.
    index
        .with(|conn| {
            conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&v2.id])
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
    assert!(changed);
    assert!(removed_files);
    assert!(crate::pages::page_file(&pages, &v1.id).is_none());
    assert!(crate::pages::page_file(&pages, &v2.id).is_none());
    assert!(index.versions(&v2.id, &HashSet::new()).unwrap().is_none());
}

#[test]
fn cross_agent_same_project_versions_group_pin_share_and_migrate_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));
    let title = "The Agentic Delivery Loop: Anyone-Can-Test, Staging vs. Prod & Feedback Loops";
    let v1_id = "66f5b65c0bc64d388d8774c3f9660569".to_owned();
    let v2_id = "c9d2457fa6b94acc930388e5d5095e2b".to_owned();
    let other_proj_id = "aaaaaaaabbbbbbbbccccccccdddddddd".to_owned();

    index
        .add(&Shown {
            id: v1_id.clone(),
            title: title.into(),
            project: "/proj/sikemux".into(),
            agent: "agent-entoma".into(),
            name: "Entoma".into(),
            ask: None,
        })
        .unwrap();
    index.pin(&v1_id, true).unwrap();
    index
        .shared(
            &v1_id,
            &Link {
                id: "share-loop".into(),
                key: "k1".into(),
                theme: String::new(),
                told: true,
            },
            None,
        )
        .unwrap();

    // A different worker publishes the same title in the same canonical project -> v2 of the same group.
    index
        .add(&Shown {
            id: v2_id.clone(),
            title: title.into(),
            project: "/proj/sikemux".into(),
            agent: "agent-aomine".into(),
            name: "Aomine".into(),
            ask: None,
        })
        .unwrap();
    // Same title in a different project must stay in its own group.
    index
        .add(&Shown {
            id: other_proj_id.clone(),
            title: title.into(),
            project: "/proj/other".into(),
            agent: "agent-aomine".into(),
            name: "Aomine".into(),
            ask: None,
        })
        .unwrap();

    let open = HashSet::new();
    let p1 = index.get(&v1_id, &open).unwrap().unwrap();
    let p2 = index.get(&v2_id, &open).unwrap().unwrap();
    let p_other = index.get(&other_proj_id, &open).unwrap().unwrap();
    assert_eq!(
        (p1.version, p1.versions, p1.latest_id.as_str()),
        (1, 2, v2_id.as_str())
    );
    assert_eq!(
        (p2.version, p2.versions, p2.latest_id.as_str()),
        (2, 2, v2_id.as_str())
    );
    assert!(
        p2.pinned,
        "v2 from another worker must inherit pinned state"
    );
    assert!(
        p2.shared.is_some(),
        "v2 must inherit group's live share link"
    );
    assert_eq!((p_other.version, p_other.versions), (1, 1));
    assert!(!p_other.pinned);

    let pending = index
        .pending_for("share-loop")
        .unwrap()
        .expect("share should be marked behind");
    assert_eq!(pending.page_id.as_deref(), Some(v2_id.as_str()));

    let listed = index.list(&[], Some("/proj/sikemux"), &open, 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, v2_id);
    assert_eq!(listed[0].versions, 2);
    assert!(listed[0].pinned);

    // Session list scoped to only v1's agent still surfaces the group's latest version (v2).
    let for_entoma = index
        .list_for_agents(&["agent-entoma".into()], &[], &open, 10)
        .unwrap();
    assert_eq!(for_entoma.len(), 1);
    assert_eq!(for_entoma[0].id, v2_id);
    assert_eq!(for_entoma[0].versions, 2);

    let versions = index.versions(&v1_id, &open).unwrap().unwrap();
    assert_eq!(versions.latest_id, v2_id);
    assert_eq!(versions.versions.len(), 2);
    assert_eq!(versions.versions[0].id, v2_id);
    assert_eq!(versions.versions[0].agent, "Aomine");
    assert_eq!(versions.versions[1].id, v1_id);
    assert_eq!(versions.versions[1].agent, "Entoma");

    // Verify v6 -> v7 migration deduplicates duplicate (project, title) page_shares and unifies pinned.
    let mig_dir = tempfile::tempdir().unwrap();
    let db_path = mig_dir.path().join(DATABASE);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE pages (
                id TEXT PRIMARY KEY, title TEXT NOT NULL, project TEXT NOT NULL DEFAULT '',
                agent TEXT NOT NULL DEFAULT '', name TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL,
                ask INTEGER, call TEXT, kept INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0, settled INTEGER, seen INTEGER NOT NULL DEFAULT 0,
                from_teammate TEXT
            );
            CREATE TABLE page_shares (
                agent TEXT NOT NULL, title TEXT NOT NULL, id TEXT NOT NULL, key TEXT NOT NULL,
                anyone INTEGER NOT NULL, expires INTEGER NOT NULL, theme TEXT NOT NULL,
                behind INTEGER NOT NULL DEFAULT 0, problem TEXT, told INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (agent, title)
            );
            INSERT INTO pages (id, title, project, agent, name, at, seen, pinned) VALUES
                ('66f5b65c0bc64d388d8774c3f9660569', 'Loop Doc', '/proj/sikemux', 'agent-1', 'Entoma', 100, 100, 1),
                ('c9d2457fa6b94acc930388e5d5095e2b', 'Loop Doc', '/proj/sikemux', 'agent-2', 'Aomine', 200, 200, 0);
            INSERT INTO page_shares (agent, title, id, key, anyone, expires, theme, behind, told) VALUES
                ('agent-1', 'Loop Doc', 'link-old', 'k1', 1, 0, '', 0, 1),
                ('agent-2', 'Loop Doc', 'link-new', 'k2', 1, 0, '', 0, 1);
            PRAGMA user_version = 6;",
        )
        .unwrap();
    }
    let migrated = PageIndex::new(Some(mig_dir.path()));
    let after = migrated
        .list(&[], Some("/proj/sikemux"), &open, 10)
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, "c9d2457fa6b94acc930388e5d5095e2b");
    assert_eq!(after[0].versions, 2);
    assert!(
        after[0].pinned,
        "migration must propagate pinned from v1 to v2"
    );
    assert!(
        after[0]
            .shared
            .as_ref()
            .is_some_and(|share| share.url.contains("link-new")),
        "migration must keep the newest share link without constraint errors"
    );
}
