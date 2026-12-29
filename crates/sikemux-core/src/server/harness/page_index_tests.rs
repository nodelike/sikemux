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

    // Aging the page far past 60 days must not expire or delete it.
    index
        .with(|conn| {
            conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&published.id])
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
    assert!(!changed);
    assert!(!removed_files);
    assert!(crate::pages::page_file(&pages, &published.id).is_some());
    let listed = index.list(&[], None, &HashSet::new(), 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].life, PageLife::Kept);

    // Explicitly deleting the page file lets sweep drop the dangling index row cleanly.
    crate::pages::remove_page_files(&pages, &published.id);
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
fn version_group_stays_permanently_even_after_aging() {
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

    // Aging both v1 and v2 far past 60 days must keep every version in the group.
    index
        .with(|conn| {
            conn.execute("UPDATE pages SET seen = 0", [])
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
    assert!(!changed);
    assert!(!removed_files);
    assert!(crate::pages::page_file(&pages, &v1.id).is_some());
    assert!(crate::pages::page_file(&pages, &v2.id).is_some());
    let group = index.versions(&v2.id, &HashSet::new()).unwrap().unwrap();
    assert_eq!(group.versions.len(), 2);
    assert!(group.versions.iter().all(|v| v.life == PageLife::Kept));
}

#[test]
fn promoted_artifacts_never_auto_expire_after_sixty_days() {
    let dir = tempfile::tempdir().unwrap();
    let pages = dir.path().join(crate::pages::FOLDER);
    let index = PageIndex::new(Some(dir.path()));

    let publish_one = |name: &str, title: &str, ask: Option<u64>| {
        let src = dir.path().join(format!("{name}.html"));
        std::fs::write(&src, format!("<p>{title}</p>")).unwrap();
        let published = crate::pages::publish(&pages, &src, title).unwrap();
        index
            .add(&Shown {
                id: published.id.clone(),
                title: title.into(),
                project: "/proj/sikemux".into(),
                agent: "agent-chief".into(),
                name: "Chief".into(),
                ask,
            })
            .unwrap();
        published.id
    };

    let pinned_id = publish_one("pinned", "Pinned Spec", None);
    index.pin(&pinned_id, true).unwrap();

    let working_id = publish_one("working", "Working Draft", None);
    index.shown_again(&working_id, None, true, None).unwrap();

    let shared_id = publish_one("shared", "Shared Report", None);
    index
        .shared(
            &shared_id,
            &Link {
                id: "share-id".into(),
                key: "share-key".into(),
                theme: String::new(),
                told: true,
                access_level: None,
                org_id: None,
                project_id: None,
                server_id: None,
                app_origin: None,
            },
            None,
        )
        .unwrap();

    let ask_id = publish_one("ask", "Ask Proposal", Some(42));
    let ordinary_id = publish_one("ordinary", "Closed Ordinary Note", None);

    let ninety_days_ago = epoch_ms().saturating_sub(90 * 24 * 60 * 60 * 1000) as i64;
    index
        .with(|conn| {
            conn.execute(
                "UPDATE pages SET at = ?1, seen = ?1, settled = CASE WHEN call IS NOT NULL THEN ?1 ELSE NULL END",
                [ninety_days_ago],
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();

    let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
    assert!(!changed);
    assert!(!removed_files);

    let all_ids = [&pinned_id, &working_id, &shared_id, &ask_id, &ordinary_id];
    for id in all_ids {
        assert!(
            crate::pages::page_file(&pages, id).is_some(),
            "promoted page file {id} should not be deleted"
        );
    }

    let listed = index
        .list(&[], Some("/proj/sikemux"), &HashSet::new(), 50)
        .unwrap();
    assert_eq!(listed.len(), all_ids.len());
    for page in &listed {
        assert_eq!(page.life, PageLife::Kept);
    }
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
                access_level: None,
                org_id: None,
                project_id: None,
                server_id: None,
                app_origin: None,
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

#[test]
fn v7_to_v8_migration_backfills_starred_versions_and_creates_anchor_tables() {
    use sikemux_view::assets::AssetKind;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);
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
                scope TEXT NOT NULL, title TEXT NOT NULL, id TEXT NOT NULL, key TEXT NOT NULL,
                anyone INTEGER NOT NULL, expires INTEGER NOT NULL, theme TEXT NOT NULL,
                behind INTEGER NOT NULL DEFAULT 0, problem TEXT, told INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (scope, title)
            );
            INSERT INTO pages (id, title, project, agent, name, at, seen, pinned) VALUES
                ('11111111111111111111111111111111', 'Architecture Plan', '/proj/sikemux', 'agent-1', 'Alpha', 100, 100, 1),
                ('22222222222222222222222222222222', 'Architecture Plan', '/proj/sikemux', 'agent-2', 'Beta', 200, 200, 0),
                ('33333333333333333333333333333333', 'Scratch Notes', '/proj/sikemux', 'agent-1', 'Alpha', 150, 150, 0);
            PRAGMA user_version = 7;",
        )
        .unwrap();
    }

    let index = PageIndex::new(Some(dir.path()));
    let v1 = index
        .get_asset_ref("11111111111111111111111111111111")
        .unwrap()
        .unwrap();
    let v2 = index
        .get_asset_ref("22222222222222222222222222222222")
        .unwrap()
        .unwrap();
    let unpinned = index
        .get_asset_ref("33333333333333333333333333333333")
        .unwrap()
        .unwrap();

    assert!(v1.starred && v1.pinned);
    assert!(v2.starred && v2.pinned);
    assert_eq!(v1.version, 1);
    assert_eq!(v2.version, 2);
    assert_eq!(v1.versions, 2);
    assert_eq!(v2.versions, 2);
    assert_eq!(v1.latest_id, v2.id);
    assert_eq!(v1.version_group, "project:/proj/sikemux::Architecture Plan");
    assert_eq!(v1.version_group, v2.version_group);
    assert_eq!(v1.asset_kind, AssetKind::Artifact);
    assert!(!unpinned.starred && !unpinned.pinned);
    assert_eq!(unpinned.version, 1);

    // Verify user_version bumped to latest schema and anchor tables + indices exist.
    {
        let conn = Connection::open(&db_path).unwrap();
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, PAGE_SHARE_SERVER_VERSION);
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(tables.iter().any(|name| name == "anchor_threads"));
        assert!(tables.iter().any(|name| name == "anchor_notes"));
        let indices: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(indices.iter().any(|name| name == "pages_work_id"));
        assert!(indices.iter().any(|name| name == "pages_version_group"));
        assert!(indices
            .iter()
            .any(|name| name == "anchor_threads_asset_resolved"));
        assert!(indices.iter().any(|name| name == "anchor_threads_work_id"));
    }

    // Re-opening is idempotent and star/pin stay synchronized.
    let reopened = PageIndex::new(Some(dir.path()));
    reopened
        .star("22222222222222222222222222222222", false)
        .unwrap();
    let v1_after = reopened
        .get_asset_ref("11111111111111111111111111111111")
        .unwrap()
        .unwrap();
    assert!(!v1_after.starred && !v1_after.pinned);
    reopened
        .pin("33333333333333333333333333333333", true)
        .unwrap();
    let starred_after = reopened
        .get_asset_ref("33333333333333333333333333333333")
        .unwrap()
        .unwrap();
    assert!(starred_after.starred && starred_after.pinned);
}

#[test]
fn index_generated_asset_dedup_revision_folding_and_projection() {
    use sikemux_view::assets::AssetKind;

    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));

    let shot_v1 = dir.path().join("shot-v1.png");
    let shot_v2 = dir.path().join("shot-v2.png");
    let deck_pdf = dir.path().join("summary.pdf");
    std::fs::write(&shot_v1, b"png-1").unwrap();
    std::fs::write(&shot_v2, b"png-2").unwrap();
    std::fs::write(&deck_pdf, b"pdf-1").unwrap();

    // First screenshot indexed with work_id + media metadata.
    let first = index
        .index_generated_asset(&GeneratedAssetInput {
            title: "Login Screen".into(),
            project: "/proj/app".into(),
            agent: "agent-1".into(),
            agent_name: "Builder".into(),
            work_id: Some(42),
            asset_kind: AssetKind::Screenshot,
            source_path: Some(shot_v1.to_string_lossy().into_owned()),
            media_meta_json: Some(r#"{"width":1440,"height":900}"#.into()),
            starred: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(first.versions, 1);
    assert_eq!(first.work_id, Some(42));
    assert_eq!(first.asset_kind, AssetKind::Screenshot);
    assert!(first.starred && first.pinned);

    // Re-indexing exact same (version_group, asset_kind, source_path) deduplicates in place.
    let dedup = index
        .index_generated_asset(&GeneratedAssetInput {
            title: "Login Screen".into(),
            project: "/proj/app".into(),
            agent: "agent-1".into(),
            agent_name: "Builder".into(),
            asset_kind: AssetKind::Screenshot,
            source_path: Some(shot_v1.to_string_lossy().into_owned()),
            media_meta_json: Some(r#"{"width":1440,"height":900,"scale":2}"#.into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dedup.id, first.id);
    assert_eq!(dedup.version, 1);
    assert_eq!(dedup.versions, 1);
    assert_eq!(dedup.work_id, Some(42));
    assert!(dedup.starred);
    assert_eq!(
        dedup.media_meta_json.as_deref(),
        Some(r#"{"width":1440,"height":900,"scale":2}"#)
    );

    // New source file with same title bumps revision to v2 and inherits starred + work_id.
    let second = index
        .index_generated_asset(&GeneratedAssetInput {
            title: "Login Screen".into(),
            project: "/proj/app".into(),
            agent: "agent-2".into(),
            agent_name: "Reviewer".into(),
            asset_kind: AssetKind::Screenshot,
            source_path: Some(shot_v2.to_string_lossy().into_owned()),
            media_meta_json: Some(r#"{"width":1440,"height":900}"#.into()),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(second.version, 2);
    assert_eq!(second.versions, 2);
    assert_eq!(second.latest_id, second.id);
    assert_eq!(second.version_group, first.version_group);
    assert_eq!(second.work_id, Some(42));
    assert!(second.starred);

    // Explicit-id page artifact and a PDF deliverable under different work_id.
    let page_v1 = index
        .index_generated_asset(&GeneratedAssetInput {
            id: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            title: "Release Spec".into(),
            project: "/proj/app".into(),
            agent: "agent-1".into(),
            agent_name: "Builder".into(),
            work_id: Some(99),
            asset_kind: AssetKind::Markdown,
            source_path: Some("/tmp/spec.md".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page_v1.version, 1);
    assert_eq!(page_v1.asset_kind, AssetKind::Markdown);

    let pdf = index
        .index_generated_asset(&GeneratedAssetInput {
            title: "Quarterly Deck".into(),
            project: "/proj/app".into(),
            agent: "agent-1".into(),
            agent_name: "Builder".into(),
            work_id: Some(42),
            asset_kind: AssetKind::Pdf,
            source_path: Some(deck_pdf.to_string_lossy().into_owned()),
            media_meta_json: Some(r#"{"pages":12}"#.into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(pdf.asset_kind, AssetKind::Pdf);

    // Query filters: work_id, starred_only, asset_kinds, and legacy list compatibility.
    let by_work = index
        .list_asset_refs(&AssetQuery {
            work_id: Some(42),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_work.len(), 2);
    assert_eq!(by_work[0].id, second.id);
    assert_eq!(by_work[0].versions, 2);
    assert_eq!(by_work[1].id, pdf.id);

    let starred_only = index
        .list_asset_refs(&AssetQuery {
            project: Some("/proj/app".into()),
            starred_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(starred_only.len(), 1);
    assert_eq!(starred_only[0].id, second.id);

    let pdfs_only = index
        .list_asset_refs(&AssetQuery {
            asset_kinds: vec![AssetKind::Pdf],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(pdfs_only.len(), 1);
    assert_eq!(pdfs_only[0].id, pdf.id);

    // Legacy ListedPage query only surfaces stored page kinds (artifact/markdown/html).
    let open = HashSet::new();
    let legacy = index.list(&[], Some("/proj/app"), &open, 20).unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].id, page_v1.id);

    // Link work updates across the version group.
    index.link_work(&second.id, Some(77)).unwrap();
    let v1_reloaded = index.get_asset_ref(&first.id).unwrap().unwrap();
    assert_eq!(v1_reloaded.work_id, Some(77));

    // Sweep must keep starred/work-linked non-page assets alive and never delete source_path files.
    let pages_dir = dir.path().join("pages");
    std::fs::create_dir_all(&pages_dir).unwrap();
    index.settle_and_sweep(&open, &pages_dir).unwrap();
    assert!(shot_v2.exists());
    assert!(deck_pdf.exists());
    assert!(index.get_asset_ref(&second.id).unwrap().is_some());
    assert!(index.get_asset_ref(&pdf.id).unwrap().is_some());
}

#[test]
fn anchor_threads_and_notes_crud_roundtrip_all_targets() {
    use sikemux_view::assets::{AnchorTarget, AnchorThreadStatus, AssetKind};

    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));

    let asset = index
        .index_generated_asset(&GeneratedAssetInput {
            id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            title: "Design Review".into(),
            project: "/proj/app".into(),
            agent: "agent-1".into(),
            agent_name: "Designer".into(),
            work_id: Some(101),
            asset_kind: AssetKind::Markdown,
            ..Default::default()
        })
        .unwrap();

    let targets = [
        AnchorTarget::MarkdownBlock {
            heading_slug: Some("architecture".into()),
            block_index: Some(3),
            quote: Some("Strict MIT core boundary".into()),
            prefix: Some("Keep ".into()),
            suffix: Some(" clean".into()),
        },
        AnchorTarget::ImagePin {
            x: 0.42,
            y: 0.75,
            width: Some(0.15),
            height: Some(0.08),
        },
        AnchorTarget::VideoTime {
            start_ms: 12_500,
            end_ms: Some(15_000),
            x: Some(0.5),
            y: Some(0.5),
        },
        AnchorTarget::PdfRegion {
            page: 4,
            x: 0.1,
            y: 0.2,
            width: 0.6,
            height: 0.12,
        },
        AnchorTarget::UrlSelector {
            url: "http://localhost:3000/library".into(),
            selector: Some("[data-testid='star-btn']".into()),
            text_hint: Some("Star".into()),
            viewport_w: Some(1440),
            viewport_h: Some(900),
        },
    ];

    let mut created_ids = Vec::new();
    for (idx, target) in targets.iter().enumerate() {
        let thread = index
            .create_anchor_thread(&NewAnchorThread {
                id: None,
                asset_id: asset.id.clone(),
                work_id: None,
                asset_version: None,
                target: target.clone(),
                created_by: "person-1".into(),
                created_by_name: "Alice".into(),
                author_kind: "person".into(),
                initial_note: Some(format!("Review note #{idx}")),
            })
            .unwrap();
        assert_eq!(thread.asset_id, asset.id);
        assert_eq!(thread.work_id, Some(101));
        assert_eq!(thread.asset_version, 1);
        assert_eq!(thread.target, *target);
        assert_eq!(thread.status, AnchorThreadStatus::Open);
        assert!(!thread.resolved);
        assert_eq!(thread.notes.len(), 1);
        assert_eq!(thread.notes[0].body, format!("Review note #{idx}"));
        created_ids.push(thread.id);
    }

    // Add reply note to first thread and verify chronological ordering.
    let reply = index
        .add_anchor_note(&NewAnchorNote {
            id: None,
            thread_id: created_ids[0].clone(),
            author_id: "agent-1".into(),
            author_name: "Designer".into(),
            author_kind: "agent".into(),
            body: "Updated the section as requested.".into(),
        })
        .unwrap();
    assert_eq!(reply.thread_id, created_ids[0]);
    let loaded = index.get_anchor_thread(&created_ids[0]).unwrap().unwrap();
    assert_eq!(loaded.notes.len(), 2);
    assert_eq!(loaded.notes[0].body, "Review note #0");
    assert_eq!(loaded.notes[1].body, "Updated the section as requested.");

    // AssetRef projection reports 5 open / 5 total threads.
    let projected = index.get_asset_ref(&asset.id).unwrap().unwrap();
    assert_eq!(projected.open_thread_count, 5);
    assert_eq!(projected.total_thread_count, 5);

    // Resolve one thread and verify lifecycle fields + indexed filtering.
    let resolved = index
        .set_anchor_thread_resolved(&created_ids[0], true, Some("person-1"))
        .unwrap()
        .unwrap();
    assert!(resolved.resolved);
    assert_eq!(resolved.status, AnchorThreadStatus::Resolved);
    assert!(resolved.resolved_at.is_some());
    assert_eq!(resolved.resolved_by.as_deref(), Some("person-1"));

    let open_only = index
        .list_anchor_threads(Some(&asset.id), None, Some(false))
        .unwrap();
    assert_eq!(open_only.len(), 4);
    let resolved_only = index
        .list_anchor_threads(Some(&asset.id), None, Some(true))
        .unwrap();
    assert_eq!(resolved_only.len(), 1);
    assert_eq!(resolved_only[0].id, created_ids[0]);
    let by_work = index.list_anchor_threads(None, Some(101), None).unwrap();
    assert_eq!(by_work.len(), 5);

    let projected_after_resolve = index.get_asset_ref(&asset.id).unwrap().unwrap();
    assert_eq!(projected_after_resolve.open_thread_count, 4);
    assert_eq!(projected_after_resolve.total_thread_count, 5);

    // Reopen resolved thread.
    let reopened = index
        .set_anchor_thread_resolved(&created_ids[0], false, None)
        .unwrap()
        .unwrap();
    assert!(!reopened.resolved);
    assert_eq!(reopened.status, AnchorThreadStatus::Open);
    assert!(reopened.resolved_at.is_none());
    assert!(reopened.resolved_by.is_none());

    // Delete thread and verify removal.
    assert!(index.delete_anchor_thread(&created_ids[0]).unwrap());
    assert!(index.get_anchor_thread(&created_ids[0]).unwrap().is_none());
    assert!(!index.delete_anchor_thread(&created_ids[0]).unwrap());
    let projected_after_delete = index.get_asset_ref(&asset.id).unwrap().unwrap();
    assert_eq!(projected_after_delete.open_thread_count, 4);
    assert_eq!(projected_after_delete.total_thread_count, 4);
}

#[test]
fn v8_to_v9_migration_adds_derived_from_json_and_preserves_provenance_across_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);
    // Create a realistic v8 pages.sqlite3 without derived_from_json.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE pages (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                project TEXT NOT NULL DEFAULT '',
                agent TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL DEFAULT '',
                at INTEGER NOT NULL,
                ask INTEGER,
                call TEXT,
                kept INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                settled INTEGER,
                seen INTEGER NOT NULL DEFAULT 0,
                from_teammate TEXT,
                starred INTEGER NOT NULL DEFAULT 0,
                work_id INTEGER,
                version_group TEXT,
                version INTEGER NOT NULL DEFAULT 1,
                asset_kind TEXT NOT NULL DEFAULT 'artifact',
                source_path TEXT,
                media_meta_json TEXT
            );
            CREATE TABLE page_shares (
                scope TEXT NOT NULL,
                title TEXT NOT NULL,
                id TEXT NOT NULL,
                key TEXT NOT NULL,
                anyone INTEGER NOT NULL,
                expires INTEGER NOT NULL,
                theme TEXT NOT NULL,
                behind INTEGER NOT NULL DEFAULT 0,
                problem TEXT,
                told INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (scope, title)
            );
            CREATE TABLE deliverable_shares (
                target_key TEXT PRIMARY KEY,
                share_id TEXT NOT NULL UNIQUE,
                key TEXT NOT NULL,
                title TEXT NOT NULL,
                kind TEXT NOT NULL,
                item_count INTEGER NOT NULL,
                items_json TEXT NOT NULL,
                told INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                problem TEXT
            );
            INSERT INTO pages (id, title, project, agent, name, at, seen, version_group, version)
            VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'Market Memo', '/proj/org', 'agent-1', 'Analyst', 1000, 1000, 'project:/proj/org::Market Memo', 1);
            PRAGMA user_version = 8;",
        )
        .unwrap();
    }

    let index = PageIndex::new(Some(dir.path()));

    // First access opens the index lazily and runs the v8 -> v9 migration;
    // existing row starts with empty derived_from without error.
    assert!(index
        .derived_from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .unwrap()
        .is_empty());

    {
        let conn = Connection::open(&db_path).unwrap();
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, PAGE_SHARE_SERVER_VERSION);
    }

    // Store provenance references (with deduplication) and verify roundtrip.
    index
        .set_derived_from(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &[
                "src:src-1@[00:12:04]".to_owned(),
                "signal:42".to_owned(),
                "src:src-1@[00:12:04]".to_owned(),
            ],
        )
        .unwrap();
    assert_eq!(
        index
            .derived_from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap(),
        vec!["src:src-1@[00:12:04]", "signal:42"]
    );

    // Archiving a revision preserves derived_from_json on both archived and active rows.
    index
        .archive_and_update(&RevisionUpdate {
            id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            archived_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            ask: None,
            new_title: None,
            fallback_project: "/proj/org",
            fallback_agent: "agent-1",
            fallback_name: "Analyst",
            fallback_old_title: "Market Memo",
            asset_kind: Some(AssetKind::Markdown),
            source_path: None,
            media_meta_json: None,
        })
        .unwrap();
    assert_eq!(
        index
            .derived_from("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
            .unwrap(),
        vec!["src:src-1@[00:12:04]", "signal:42"]
    );
    assert_eq!(
        index
            .derived_from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap(),
        vec!["src:src-1@[00:12:04]", "signal:42"]
    );
}

#[test]
fn provenance_ref_enforces_uuid_and_rejects_local_paths_and_rowids() {
    use serde_json::json;
    use uuid::Uuid;

    let card_id = format!("card-{}", Uuid::now_v7());
    let src_id = format!("src-{}", Uuid::now_v7());

    // Structured JSON objects & compact canonical strings succeed.
    let parsed_card = ProvenanceRef::parse_value(&json!({
        "cardId": card_id,
        "version": 3,
        "updatedAtMs": 55_000
    }))
    .expect("structured card ref");
    assert_eq!(
        parsed_card,
        ProvenanceRef::Card {
            card_id: card_id.clone(),
            version: 3,
            updated_at_ms: Some(55_000),
        }
    );

    let parsed_src = ProvenanceRef::parse_value(&json!({
        "sourceId": src_id,
        "anchor": "00:12:04"
    }))
    .expect("structured source ref");
    assert_eq!(
        parsed_src,
        ProvenanceRef::Source {
            source_id: src_id.clone(),
            anchor: Some("00:12:04".to_owned()),
        }
    );

    let compact_card =
        ProvenanceRef::parse_str(&format!("card:{card_id}@v2")).expect("compact card ref");
    assert_eq!(
        compact_card,
        ProvenanceRef::Card {
            card_id: card_id.clone(),
            version: 2,
            updated_at_ms: None,
        }
    );

    let compact_src =
        ProvenanceRef::parse_str(&format!("src:{src_id}@chunk:4")).expect("compact source ref");
    assert_eq!(
        compact_src,
        ProvenanceRef::Source {
            source_id: src_id.clone(),
            anchor: Some("chunk:4".to_owned()),
        }
    );

    // Local paths and integer rowids are strictly rejected.
    for bad in [
        "/Users/alice/notes/research.md",
        "./docs/plan.md",
        "~/Desktop/memo.md",
        "file:///tmp/spec.html",
        "C:\\Users\\alice\\spec.md",
        "42",
        "#42",
        "sig:42",
        "card:42",
        "src:99",
        "card-not-a-uuid@v1",
    ] {
        assert!(
            ProvenanceRef::parse_str(bad).is_err(),
            "expected `{bad}` to be rejected"
        );
    }
}

#[test]
fn artifact_staleness_tracks_topic_card_version_bumps_and_retirements() {
    use crate::server::harness::pages::compute_artifact_staleness_from_versions;
    use crate::server::memory::research::{
        lookup_topic_card_versions_conn, save_topic_card_conn, SaveCardRequest,
    };

    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));
    let page_id = "cccccccccccccccccccccccccccccccc";
    index
        .add(&Shown {
            id: page_id.to_owned(),
            title: "Architecture Brief".to_owned(),
            project: "/proj/org".to_owned(),
            agent: "agent-1".to_owned(),
            name: "Analyst".to_owned(),
            ask: None,
        })
        .unwrap();

    let mut conn_owned = crate::server::memory::test_connection();
    let conn = &mut conn_owned;
    let store_key = "repo:nodelike/sikemux";

    let v1 = save_topic_card_conn(
        conn,
        &SaveCardRequest {
            store_key: store_key.to_owned(),
            topic_key: Some("artifact-staleness-topic".to_owned()),
            title: Some("Artifact Staleness Topic".to_owned()),
            add_claims: vec!["Initial v1 claim.".to_owned()],
            created_by: "agent-1".to_owned(),
            ..Default::default()
        },
        10_000,
    )
    .unwrap();

    let src_id = format!("src-{}", uuid::Uuid::now_v7());
    let refs = vec![
        ProvenanceRef::Card {
            card_id: v1.card.card_id.clone(),
            version: v1.card.version,
            updated_at_ms: Some(v1.card.updated_at_ms),
        },
        ProvenanceRef::Source {
            source_id: src_id,
            anchor: Some("00:05:00".to_owned()),
        },
    ];
    index.set_provenance(page_id, &refs).unwrap();

    // Batch provenance_map returns the structured refs and staleness is false at v1.
    let prov_map = index.provenance_map(&[page_id.to_owned()]).unwrap();
    let stored = prov_map.get(page_id).expect("stored provenance");
    assert_eq!(stored.len(), 2);
    let live_v1 =
        lookup_topic_card_versions_conn(conn, std::slice::from_ref(&v1.card.card_id)).unwrap();
    let s1 = compute_artifact_staleness_from_versions(stored, &live_v1);
    assert!(!s1.is_stale);
    assert!(s1.stale_cards.is_empty());

    // Save Topic Card to v2 -> artifact immediately computes as stale.
    let _v2 = save_topic_card_conn(
        conn,
        &SaveCardRequest {
            store_key: store_key.to_owned(),
            card_id: Some(v1.card.card_id.clone()),
            add_claims: vec!["Second claim advances version to v2.".to_owned()],
            created_by: "agent-1".to_owned(),
            ..Default::default()
        },
        20_000,
    )
    .unwrap();

    let live_v2 =
        lookup_topic_card_versions_conn(conn, std::slice::from_ref(&v1.card.card_id)).unwrap();
    let s2 = compute_artifact_staleness_from_versions(stored, &live_v2);
    assert!(s2.is_stale);
    assert_eq!(s2.stale_cards.len(), 1);
    assert_eq!(s2.stale_cards[0].card_id, v1.card.card_id);
    assert_eq!(s2.stale_cards[0].artifact_version, 1);
    assert_eq!(s2.stale_cards[0].current_version, 2);
    assert!(!s2.stale_cards[0].retired);

    // Retire Topic Card (soft-delete tombstone) -> artifact reports retired: true.
    let _v3 = save_topic_card_conn(
        conn,
        &SaveCardRequest {
            store_key: store_key.to_owned(),
            card_id: Some(v1.card.card_id.clone()),
            retire: true,
            created_by: "agent-1".to_owned(),
            ..Default::default()
        },
        30_000,
    )
    .unwrap();

    let live_v3 =
        lookup_topic_card_versions_conn(conn, std::slice::from_ref(&v1.card.card_id)).unwrap();
    let s3 = compute_artifact_staleness_from_versions(stored, &live_v3);
    assert!(s3.is_stale);
    assert_eq!(s3.stale_cards.len(), 1);
    assert!(s3.stale_cards[0].retired);
    assert_eq!(s3.stale_cards[0].current_version, 3);
}

#[test]
fn listed_page_staleness_fields_are_optional_and_wire_compatible() {
    use sikemux_calls::harness::{ListedPage, PageLife};

    // Legacy payload without isStale/derivedFrom deserializes cleanly with defaults.
    let legacy_json = serde_json::json!({
        "id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "title": "Legacy Page",
        "shownAt": 1000,
        "versions": 1,
        "life": "kept"
    });
    let parsed: ListedPage = serde_json::from_value(legacy_json).expect("decode legacy ListedPage");
    assert!(!parsed.is_stale);
    assert!(parsed.derived_from.is_empty());

    // Default values are omitted on the wire to keep existing payloads untouched.
    let encoded_default = serde_json::to_value(&parsed).expect("encode default");
    let default_obj = encoded_default.as_object().expect("json object");
    assert!(!default_obj.contains_key("isStale"));
    assert!(!default_obj.contains_key("derivedFrom"));

    // Populated provenance/staleness fields serialize in camelCase.
    let stale_page = ListedPage {
        id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
        title: "Stale Report".to_owned(),
        project: "/proj/sikemux".to_owned(),
        agent: "@Igaguri".to_owned(),
        agent_id: "agent-1".to_owned(),
        shown_at: 2000,
        version: 1,
        versions: 1,
        latest_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
        pinned: false,
        life: PageLife::Kept,
        shared: None,
        from_teammate: None,
        kind: "markdown".to_owned(),
        is_stale: true,
        derived_from: vec!["card:card-1@v1".to_owned(), "src:src-1@00:05:00".to_owned()],
    };
    let encoded_stale = serde_json::to_value(&stale_page).expect("encode stale");
    assert_eq!(encoded_stale.get("isStale"), Some(&serde_json::json!(true)));
    assert_eq!(
        encoded_stale.get("derivedFrom"),
        Some(&serde_json::json!(["card:card-1@v1", "src:src-1@00:05:00"]))
    );
    let roundtrip: ListedPage = serde_json::from_value(encoded_stale).expect("roundtrip");
    assert_eq!(roundtrip, stale_page);
}

#[test]
fn v10_to_v11_migration_adds_share_server_columns_and_uses_stored_app_origin() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(DATABASE);

    // Seed a v10 database (like v0.6.11-nightly) without server_id/app_origin columns.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE pages (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                project TEXT NOT NULL DEFAULT '',
                agent TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL DEFAULT '',
                at INTEGER NOT NULL,
                ask INTEGER,
                call TEXT,
                kept INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                settled INTEGER,
                seen INTEGER NOT NULL DEFAULT 0,
                from_teammate TEXT,
                starred INTEGER NOT NULL DEFAULT 0,
                work_id INTEGER,
                version_group TEXT,
                version INTEGER NOT NULL DEFAULT 1,
                asset_kind TEXT NOT NULL DEFAULT 'artifact',
                source_path TEXT,
                media_meta_json TEXT,
                derived_from_json TEXT
            );
            CREATE TABLE page_shares (
                scope TEXT NOT NULL,
                title TEXT NOT NULL,
                id TEXT NOT NULL,
                key TEXT NOT NULL,
                anyone INTEGER NOT NULL,
                expires INTEGER NOT NULL,
                theme TEXT NOT NULL,
                behind INTEGER NOT NULL DEFAULT 0,
                problem TEXT,
                told INTEGER NOT NULL DEFAULT 0,
                access_level TEXT,
                org_id TEXT,
                project_id TEXT,
                PRIMARY KEY (scope, title)
            );
            CREATE TABLE deliverable_shares (
                target_key TEXT PRIMARY KEY,
                share_id TEXT NOT NULL UNIQUE,
                key TEXT NOT NULL,
                title TEXT NOT NULL,
                kind TEXT NOT NULL,
                item_count INTEGER NOT NULL,
                items_json TEXT NOT NULL,
                told INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                problem TEXT,
                access_level TEXT,
                org_id TEXT,
                project_id TEXT
            );
            PRAGMA user_version = 10;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO pages (id, title, project, agent, name, at, seen, version_group, version, asset_kind)
             VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'Legacy Share', '/proj/swishx', 'a1', 'Bot', 1000, 1000, 'project:/proj/swishx::Legacy Share', 1, 'artifact')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO page_shares (scope, title, id, key, anyone, expires, theme, behind, told)
             VALUES ('project:/proj/swishx', 'Legacy Share', 'legacy123', 'klegacy', 1, 0, '', 0, 0)",
            [],
        )
        .unwrap();
    }

    let index = PageIndex::new(Some(dir.path()));
    let legacy = index
        .share_by_id("legacy123")
        .unwrap()
        .expect("legacy share readable after v10 -> v11 migration");
    assert_eq!(legacy.server_id, None);
    assert_eq!(legacy.app_origin, None);

    {
        let conn = Connection::open(&db_path).unwrap();
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, PAGE_SHARE_SERVER_VERSION);
    }

    // Storing a share with explicit server_id & app_origin returns that origin right from list()/get().
    index
        .add(&Shown {
            id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            title: "EE Share".into(),
            project: "/proj/swishx".into(),
            agent: "a1".into(),
            name: "Bot".into(),
            ask: None,
        })
        .unwrap();
    index
        .shared(
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            &Link {
                id: "ee456".into(),
                key: "kee".into(),
                theme: String::new(),
                told: false,
                access_level: Some("org".into()),
                org_id: Some("org_swishx".into()),
                project_id: None,
                server_id: Some("srv_aae0550a1b664088".into()),
                app_origin: Some("https://app.sikemux.swishx.com".into()),
            },
            None,
        )
        .unwrap();

    let listed = index
        .get("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", &HashSet::new())
        .unwrap()
        .unwrap();
    assert_eq!(
        listed.shared.as_ref().map(|s| s.url.as_str()),
        Some("https://app.sikemux.swishx.com/p/ee456#kee")
    );
    let batch = index
        .share_servers_by_ids(&["ee456".into(), "legacy123".into()])
        .unwrap();
    assert_eq!(
        batch.get("ee456"),
        Some(&(
            Some("srv_aae0550a1b664088".into()),
            Some("https://app.sikemux.swishx.com".into()),
        ))
    );
    assert_eq!(batch.get("legacy123"), Some(&(None, None)));
}

#[test]
fn synced_share_preserves_server_metadata_on_pre_v11_sync_and_rejects_untrusted_origins() {
    let dir = tempfile::tempdir().unwrap();
    let index = PageIndex::new(Some(dir.path()));
    index
        .add(&Shown {
            id: "cccccccccccccccccccccccccccccccc".into(),
            title: "Design Doc".into(),
            project: "/proj/swishx".into(),
            agent: "a1".into(),
            name: "Bot".into(),
            ask: None,
        })
        .unwrap();

    // Record a v11 share with server_id + app_origin.
    index
        .record_synced_share(
            "cccccccccccccccccccccccccccccccc",
            "a1",
            "Design Doc",
            &Link {
                id: "share_same".into(),
                key: "ksame".into(),
                theme: String::new(),
                told: false,
                access_level: Some("org".into()),
                org_id: Some("org_swishx".into()),
                project_id: None,
                server_id: Some("srv_swishx".into()),
                app_origin: Some("https://APP.SIKEMUX.SWISHX.COM/".into()),
            },
        )
        .unwrap();

    // Canonicalized on ingest.
    let saved = index.share_by_id("share_same").unwrap().unwrap();
    assert_eq!(saved.server_id.as_deref(), Some("srv_swishx"));
    assert_eq!(
        saved.app_origin.as_deref(),
        Some("https://app.sikemux.swishx.com")
    );

    // An older pre-v11 host re-syncs the SAME share ID with server_id/app_origin = None.
    // Must preserve our recorded server_id and app_origin.
    index
        .record_synced_share(
            "cccccccccccccccccccccccccccccccc",
            "a1",
            "Design Doc",
            &Link {
                id: "share_same".into(),
                key: "ksame".into(),
                theme: String::new(),
                told: true,
                access_level: Some("org".into()),
                org_id: Some("org_swishx".into()),
                project_id: None,
                server_id: None,
                app_origin: None,
            },
        )
        .unwrap();
    let after_old_sync = index.share_by_id("share_same").unwrap().unwrap();
    assert_eq!(after_old_sync.server_id.as_deref(), Some("srv_swishx"));
    assert_eq!(
        after_old_sync.app_origin.as_deref(),
        Some("https://app.sikemux.swishx.com")
    );

    // A DIFFERENT share ID replacing the group must NOT inherit stale server metadata, and
    // invalid app_origin values are stripped to None on ingest.
    index
        .record_synced_share(
            "cccccccccccccccccccccccccccccccc",
            "a1",
            "Design Doc",
            &Link {
                id: "share_new".into(),
                key: "knew".into(),
                theme: String::new(),
                told: false,
                access_level: Some("public".into()),
                org_id: None,
                project_id: None,
                server_id: None,
                app_origin: Some("javascript:alert(1)".into()),
            },
        )
        .unwrap();
    let replaced = index.share_by_id("share_new").unwrap().unwrap();
    assert_eq!(replaced.server_id, None);
    assert_eq!(replaced.app_origin, None);

    // Even if a malicious/corrupt app_origin is written directly to SQLite, listed_row ignores it
    // and falls back to the default origin instead of emitting it verbatim.
    let db_path = dir.path().join(DATABASE);
    let default_url = crate::server::share::page::url("share_new", "knew");
    for bad_origin in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "http://evil.tld",
        "https://user:pass@evil.tld",
        "https://evil.tld/r?u=foo",
    ] {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE page_shares SET app_origin = ?1 WHERE id = 'share_new'",
            [bad_origin],
        )
        .unwrap();
        let listed = index
            .get("cccccccccccccccccccccccccccccccc", &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(
            listed.shared.as_ref().map(|s| s.url.as_str()),
            Some(default_url.as_str()),
            "listed_row must reject untrusted app_origin {bad_origin:?}"
        );
    }

    // Chunked share_servers_by_ids works cleanly above 500 IDs.
    let mut ids: Vec<String> = (0..550).map(|i| format!("missing_{i}")).collect();
    ids.push("share_new".into());
    let batch = index.share_servers_by_ids(&ids).unwrap();
    assert!(batch.contains_key("share_new"));
}
