use super::*;

#[test]
fn extracts_react_portfolio_domains_from_next_config_and_metadata() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"name":"react-portfolio","private":true}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("README.md"),
        "# react-portfolio\n\nThis is a [Next.js](https://nextjs.org) project bootstrapped with create-next-app.\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("next.config.mjs"),
        r#"export default {
  images: {
    remotePatterns: [
      { protocol: 'https', hostname: 'images.unsplash.com' },
      { protocol: 'https', hostname: 'cdn.nodelike.com' },
    ],
  },
  async redirects() {
    return [
      {
        source: '/:path*',
        has: [{ type: 'host', value: 'kishorely.com' }],
        destination: 'https://nodelike.com/:path*',
        permanent: true,
      },
    ];
  },
};"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("src/lib")).unwrap();
    std::fs::write(
        dir.path().join("src/lib/metadata.js"),
        r#"export const SITE_URL = 'https://www.nodelike.com';
export const ALT_URL = 'https://kishorely.com';
export const metadata = {
  metadataBase: new URL(SITE_URL),
  openGraph: { url: 'https://nodelike.com', images: ['https://res.cloudinary.com/demo/image.png'] },
};"#,
    )
    .unwrap();

    let card = extract_card(
        dir.path(),
        "react-portfolio",
        Some("github.com/nodelike/react-portfolio"),
        &CardMemorySignals::default(),
        None,
    );
    assert_eq!(card.slug, "react-portfolio");
    assert!(
        card.owns.contains(&"nodelike.com".to_owned()),
        "missing nodelike.com: {:?}",
        card.owns
    );
    assert!(
        card.owns.contains(&"kishorely.com".to_owned()),
        "missing kishorely.com: {:?}",
        card.owns
    );
    assert!(
        !card
            .owns
            .iter()
            .any(|d| d.contains("unsplash") || d.contains("cloudinary")),
        "CDN hosts must be excluded: {:?}",
        card.owns
    );
}

#[test]
fn extracts_cname_vercel_cargo_and_memory_overrides() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("CNAME"), "docs.sikemux.com\n").unwrap();
    std::fs::write(
        dir.path().join("vercel.json"),
        r#"{"redirects":[{"source":"/","destination":"https://sikemux.com"}]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"sikemux-core\"\ndescription = \"Multi-agent engineering workbench\"\n",
    )
    .unwrap();

    let auto = extract_card(
        dir.path(),
        "sikemux",
        Some("github.com/nodelike/sikemux"),
        &CardMemorySignals::default(),
        None,
    );
    assert!(auto.owns.contains(&"docs.sikemux.com".to_owned()));
    assert!(auto.owns.contains(&"sikemux.com".to_owned()));
    assert_eq!(auto.mission, "Multi-agent engineering workbench");

    // Space memory override enriches or overrides cleanly.
    let space_signals = CardMemorySignals {
        space_texts: vec![
            "project-card sikemux: owns: sikemux.com, docs.sikemux.com | mission: Agent workbench"
                .to_owned(),
        ],
        ..CardMemorySignals::default()
    };
    let from_mem = extract_card(
        dir.path(),
        "sikemux",
        Some("github.com/nodelike/sikemux"),
        &space_signals,
        None,
    );
    assert_eq!(
        from_mem.owns,
        vec!["sikemux.com".to_owned(), "docs.sikemux.com".to_owned()]
    );
    assert_eq!(from_mem.mission, "Agent workbench");

    // Explicit manual file override takes top priority.
    let manual = CardOverride {
        owns: Some(vec!["custom.sikemux.dev".to_owned()]),
        mission: Some("Manual mission override".to_owned()),
    };
    let overridden = extract_card(
        dir.path(),
        "sikemux",
        Some("github.com/nodelike/sikemux"),
        &space_signals,
        Some(&manual),
    );
    assert_eq!(overridden.owns, vec!["custom.sikemux.dev".to_owned()]);
    assert_eq!(overridden.mission, "Manual mission override");
}

#[tokio::test(flavor = "multi_thread")]
async fn extracts_package_homepage_pyproject_and_invalidates_lazily() {
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    std::fs::write(
        repo.path().join("package.json"),
        r#"{"name":"@nodelike/bench","homepage":"https://bench.nodelike.com","description":"Local inference benchmarks"}"#,
    )
    .unwrap();
    std::fs::write(
        repo.path().join("pyproject.toml"),
        "[project]\nname = \"quantcliff\"\nhomepage = \"https://quantcliff.ai\"\n",
    )
    .unwrap();

    let project = add_project(&core, AddProjectParams::at(repo.path().to_owned()))
        .await
        .unwrap();
    let first = card_for(&core, &project);
    assert!(first.owns.contains(&"bench.nodelike.com".to_owned()));
    assert!(first.owns.contains(&"quantcliff.ai".to_owned()));
    assert_eq!(first.mission, "Local inference benchmarks");

    // Writing a manual override file lazily invalidates on mtime without polling.
    std::fs::write(
        data.path().join(OVERRIDES_FILE),
        serde_json::to_string(&SavedOverrides {
            overrides: HashMap::from([(
                project.path.to_string_lossy().into_owned(),
                CardOverride {
                    owns: Some(vec!["override.nodelike.com".to_owned()]),
                    mission: Some("Pinned lab mission".to_owned()),
                },
            )]),
        })
        .unwrap(),
    )
    .unwrap();
    let updated = card_for(&core, &project);
    assert_eq!(updated.owns, vec!["override.nodelike.com".to_owned()]);
    assert_eq!(updated.mission, "Pinned lab mission");
    assert!(updated.owned_pinned);
    assert_eq!(updated.owned_sources, vec!["pinned".to_owned()]);
    assert!(updated.mission_pinned);
    assert_eq!(updated.mission_source, "pinned");
}

#[test]
fn tracks_per_signal_provenance_for_configs_manifests_docs_git_memory_and_none() {
    // 1. next.config.mjs + git remote + README.md
    let portfolio = tempfile::tempdir().unwrap();
    std::fs::write(
        portfolio.path().join("next.config.mjs"),
        r#"export default {
  async redirects() {
    return [{ has: [{ type: 'host', value: 'kishorely.com' }], destination: 'https://nodelike.com/' }];
  },
};"#,
    )
    .unwrap();
    std::fs::write(
        portfolio.path().join("README.md"),
        "# react-portfolio\n\nA modern, clean portfolio website built with Next.js 15.\n",
    )
    .unwrap();
    let card = extract_card(
        portfolio.path(),
        "react-portfolio",
        Some("github.com/nodelike/react-portfolio"),
        &CardMemorySignals::default(),
        None,
    );
    assert_eq!(card.mission_source, "README.md");
    assert!(!card.mission_pinned);
    assert!(!card.owned_pinned);
    assert_eq!(
        card.owns,
        vec![
            "nodelike.com".to_owned(),
            "kishorely.com".to_owned(),
            "github.com/nodelike/react-portfolio".to_owned(),
        ]
    );
    assert_eq!(
        card.owned_sources,
        vec!["next.config.mjs".to_owned(), "git remote".to_owned()]
    );
    assert_eq!(
        card.owned_item_sources,
        vec![
            "next.config.mjs".to_owned(),
            "next.config.mjs".to_owned(),
            "git remote".to_owned(),
        ]
    );

    // 2. No mission found, git remote only
    let gotrade = tempfile::tempdir().unwrap();
    let bare = extract_card(
        gotrade.path(),
        "gotrade",
        Some("github.com/nodelike/gotrade"),
        &CardMemorySignals::default(),
        None,
    );
    assert_eq!(bare.mission, "");
    assert_eq!(bare.mission_source, "none found");
    assert!(!bare.mission_pinned);
    assert_eq!(bare.owns, vec!["github.com/nodelike/gotrade".to_owned()]);
    assert_eq!(bare.owned_sources, vec!["git remote".to_owned()]);
    assert_eq!(bare.owned_item_sources, vec!["git remote".to_owned()]);

    // 3. Cargo.toml mission + memory domain enrichment + git remote
    let sikemux = tempfile::tempdir().unwrap();
    std::fs::write(
        sikemux.path().join("Cargo.toml"),
        "[package]\nname = \"sikemux\"\ndescription = \"Multi-agent workbench\"\n",
    )
    .unwrap();
    let signals = CardMemorySignals {
        space_texts: vec!["sikemux owns sikemux.com and docs.sikemux.com".to_owned()],
        ..CardMemorySignals::default()
    };
    let from_cargo_and_mem = extract_card(
        sikemux.path(),
        "sikemux",
        Some("github.com/nodelike/sikemux"),
        &signals,
        None,
    );
    assert_eq!(from_cargo_and_mem.mission, "Multi-agent workbench");
    assert_eq!(from_cargo_and_mem.mission_source, "Cargo.toml");
    assert!(!from_cargo_and_mem.mission_pinned);
    assert_eq!(
        from_cargo_and_mem.owned_sources,
        vec!["memory".to_owned(), "git remote".to_owned()]
    );
    assert_eq!(
        from_cargo_and_mem.owned_item_sources,
        vec![
            "memory".to_owned(),
            "memory".to_owned(),
            "git remote".to_owned(),
        ]
    );

    // 4. package.json mission beats README.md
    let pkg = tempfile::tempdir().unwrap();
    std::fs::write(
        pkg.path().join("package.json"),
        r#"{"name":"@nodelike/sdk","description":"Client SDK for Sikemux"}"#,
    )
    .unwrap();
    std::fs::write(
        pkg.path().join("README.md"),
        "# sdk\n\nFallback readme description.\n",
    )
    .unwrap();
    let from_pkg = extract_card(pkg.path(), "sdk", None, &CardMemorySignals::default(), None);
    assert_eq!(from_pkg.mission, "Client SDK for Sikemux");
    assert_eq!(from_pkg.mission_source, "package.json");
    assert_eq!(from_pkg.owns, vec!["@nodelike/sdk".to_owned()]);
    assert_eq!(from_pkg.owned_sources, vec!["package.json".to_owned()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn space_context_overrides_pinning_org_fence_and_live_chief_preview() {
    use crate::server::access::Peer;
    use crate::server::memory::{person_add, rekey};
    use crate::server::workspace::{
        add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
        SpacesParams, UpdateProjectParams,
    };
    use crate::server::ServerCore;
    use sikemux_calls::memory::{MemoryAddParams, NewMemory};
    use sikemux_view::memory::Store;
    use sikemux_view::workspace::SpaceInfo;

    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(data.path())).unwrap());

    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-personal".into(),
                    name: "Personal".into(),
                    icon: "home".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    // Even if a fenced org space is listed in overlap_spaces, it must be ignored.
                    overlap_spaces: vec!["space-swishx".into()],
                },
                SpaceInfo {
                    id: "space-swishx".into(),
                    name: "SwishX".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-swishx".into()),
                    chief: None,
                    overlap_spaces: vec!["space-personal".into()],
                },
            ],
        },
    )
    .unwrap();

    let make_proj = |name: &str| {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };

    let sikemux_dir = make_proj("sikemux");
    let benchnode_dir = make_proj("benchnode");
    std::fs::write(
        benchnode_dir.join("README.md"),
        "# benchnode\n\nOpen local-AI inference lab and workbench.\n",
    )
    .unwrap();
    let portfolio_dir = make_proj("react-portfolio");
    std::fs::write(
        portfolio_dir.join("next.config.mjs"),
        "export default { async redirects() { return [{ destination: 'https://nodelike.com', has: [{ type: 'host', value: 'kishorely.com' }] }]; } };",
    )
    .unwrap();
    let swishx_dir = make_proj("swishx-secret-api");
    std::fs::write(swishx_dir.join("CNAME"), "secret.swishx.internal.com\n").unwrap();
    std::fs::write(
        swishx_dir.join("README.md"),
        "# swishx-secret-api\n\nConfidential org backend.\n",
    )
    .unwrap();

    let sikemux = add_project(&core, AddProjectParams::at(sikemux_dir.clone()))
        .await
        .unwrap();
    let benchnode = add_project(&core, AddProjectParams::at(benchnode_dir.clone()))
        .await
        .unwrap();
    let portfolio = add_project(&core, AddProjectParams::at(portfolio_dir.clone()))
        .await
        .unwrap();
    let swishx = add_project(&core, AddProjectParams::at(swishx_dir.clone()))
        .await
        .unwrap();

    for (proj, space_id) in [
        (&sikemux, "space-personal"),
        (&benchnode, "space-personal"),
        (&portfolio, "space-personal"),
        (&swishx, "space-swishx"),
    ] {
        update_project(
            &core,
            UpdateProjectParams::space(proj.id.clone(), Some(space_id.into())),
        )
        .unwrap();
    }
    rekey(&core, &[]);

    core.workspaces()
        .set_chief(&sikemux.id, "chief-sikemux", 1)
        .unwrap();

    // Add Personal space memory and SwishX org space memory.
    person_add(
        &core,
        Peer::App,
        MemoryAddParams {
            project: sikemux.path.to_string_lossy().into_owned(),
            entry: NewMemory::Rule {
                text: "Ask before buying a domain.".into(),
                goal: None,
                sensitive: false,
                store: Store::Space,
                pinned: false,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();
    person_add(
        &core,
        Peer::App,
        MemoryAddParams {
            project: sikemux.path.to_string_lossy().into_owned(),
            entry: NewMemory::Knowledge {
                text: "nodelike.com belongs to react-portfolio.".into(),
                about: Vec::new(),
                sensitive: false,
                check: None,
                store: Store::Space,
                pinned: true,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();
    person_add(
        &core,
        Peer::App,
        MemoryAddParams {
            project: swishx.path.to_string_lossy().into_owned(),
            entry: NewMemory::Knowledge {
                text: "SwishX internal production secret policy.".into(),
                about: Vec::new(),
                sensitive: false,
                check: None,
                store: Store::Space,
                pinned: true,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();

    // Read Personal space context framed for sikemux's @Chief.
    let ctx = read_space_context(
        &core,
        SpaceContextParams {
            space_id: None,
            project: Some(sikemux.path.to_string_lossy().into_owned()),
        },
    )
    .await
    .unwrap()
    .expect("sikemux belongs to Personal space");

    assert_eq!(ctx.space_id, "space-personal");
    assert_eq!(ctx.name, "Personal");
    assert!(!ctx.is_org_fenced);
    assert_eq!(ctx.fenced_spaces, vec!["SwishX".to_owned()]);
    assert!(ctx.overlap_spaces.is_empty());
    assert_eq!(ctx.preview_for_project.as_deref(), Some("sikemux"));
    assert_eq!(
        ctx.projects
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        vec!["benchnode", "react-portfolio", "sikemux"]
    );

    let bench_card = ctx.projects.iter().find(|p| p.name == "benchnode").unwrap();
    assert_eq!(
        bench_card.mission,
        "Open local-AI inference lab and workbench"
    );
    assert_eq!(bench_card.mission_source, "README.md");
    assert!(!bench_card.mission_pinned);

    let portfolio_card = ctx
        .projects
        .iter()
        .find(|p| p.name == "react-portfolio")
        .unwrap();
    assert!(portfolio_card
        .owned_names
        .contains(&"nodelike.com".to_owned()));
    assert!(portfolio_card
        .owned_names
        .contains(&"kishorely.com".to_owned()));
    assert_eq!(
        portfolio_card.owned_sources,
        vec!["next.config.mjs".to_owned()]
    );

    // Verify chief_preview contains exact workspace_directory_untold text + Space (Personal): block,
    // omits sikemux itself, and excludes all fenced SwishX details.
    let untold = super::super::chief::workspace_directory_untold(&core, "chief-sikemux")
        .expect("first chief turn receives workspace directory");
    assert!(ctx.chief_preview.starts_with(&untold.text));
    assert!(ctx.chief_preview.contains("Space (Personal):"));
    assert!(ctx.chief_preview.contains("Ask before buying a domain."));
    assert!(ctx
        .chief_preview
        .contains("nodelike.com belongs to react-portfolio."));
    assert!(!ctx.chief_preview.contains("(chief:sikemux)"));
    assert!(!ctx.chief_preview.contains("swishx-secret-api"));
    assert!(!ctx.chief_preview.contains("secret.swishx.internal.com"));
    assert!(!ctx.chief_preview.contains("Confidential org backend"));
    assert!(!ctx
        .chief_preview
        .contains("SwishX internal production secret policy"));
    assert_eq!(
        ctx.preview_tokens,
        ctx.chief_preview.chars().count().div_ceil(4) as u32
    );

    // Pin mission (>72 chars clipped) and owned_names (>5 capped, deduped) on benchnode.
    let long_mission = "A".repeat(90);
    let updated = set_project_card(
        &core,
        SetProjectCardParams {
            project: benchnode.id.clone(),
            space_id: None,
            preview_project: Some(sikemux.path.to_string_lossy().into_owned()),
            mission: Some(Some(long_mission)),
            owned_names: Some(Some(vec![
                "anumana.ai".into(),
                "ANUMANA.AI".into(),
                "bench.nodelike.com".into(),
                "hf.co/nodelike".into(),
                "four.dev".into(),
                "five.dev".into(),
                "six-dropped.dev".into(),
            ])),
        },
    )
    .await
    .unwrap();

    assert!(updated.card.mission_pinned);
    assert_eq!(updated.card.mission_source, "pinned");
    assert!(updated.card.mission.chars().count() <= MAX_MISSION_CHARS);
    assert!(updated.card.owned_pinned);
    assert_eq!(updated.card.owned_sources, vec!["pinned".to_owned()]);
    assert_eq!(
        updated.card.owned_names,
        vec![
            "anumana.ai".to_owned(),
            "bench.nodelike.com".to_owned(),
            "hf.co/nodelike".to_owned(),
            "four.dev".to_owned(),
            "five.dev".to_owned(),
        ]
    );
    assert_eq!(
        updated.card.owned_item_sources,
        vec!["pinned".to_owned(); 5]
    );

    // Live preview and next @Chief turn immediately see the edit!
    let refreshed = updated.space_context.expect("refreshed space context");
    assert!(refreshed.chief_preview.contains("anumana.ai"));
    assert!(refreshed.chief_preview.contains("bench.nodelike.com"));
    assert!(!refreshed.chief_preview.contains("six-dropped.dev"));
    assert_eq!(
        refreshed.preview_tokens,
        refreshed.chief_preview.chars().count().div_ceil(4) as u32
    );

    let next_turn_dir = super::super::chief::workspace_directory_untold(&core, "chief-sikemux")
        .expect("chief turn immediately sees updated workspace directory after override");
    assert!(next_turn_dir.text.contains("anumana.ai"));

    // Pinning freezes auto-detection even when README.md changes on disk.
    std::fs::write(
        benchnode_dir.join("README.md"),
        "# benchnode\n\nUpdated README mission after pin.\n",
    )
    .unwrap();
    let still_pinned = card_view_for(&core, &benchnode);
    assert!(still_pinned.mission_pinned);
    assert_eq!(still_pinned.mission_source, "pinned");
    assert!(!still_pinned.mission.contains("Updated README"));

    // Clearing ONLY mission (null) restores auto-detection for mission (reading updated README.md)
    // while keeping owned_names pinned!
    let mission_reset = set_project_card(
        &core,
        SetProjectCardParams {
            project: benchnode.id.clone(),
            space_id: None,
            preview_project: Some(sikemux.path.to_string_lossy().into_owned()),
            mission: Some(None),
            owned_names: None,
        },
    )
    .await
    .unwrap();
    assert!(!mission_reset.card.mission_pinned);
    assert_eq!(mission_reset.card.mission_source, "README.md");
    assert_eq!(
        mission_reset.card.mission,
        "Updated README mission after pin"
    );
    assert!(mission_reset.card.owned_pinned);
    assert_eq!(mission_reset.card.owned_sources, vec!["pinned".to_owned()]);

    // Pinning owned_names to empty vec freezes owned_names as empty (not auto-detected).
    let empty_pinned = set_project_card(
        &core,
        SetProjectCardParams {
            project: portfolio.id.clone(),
            space_id: None,
            preview_project: None,
            mission: None,
            owned_names: Some(Some(Vec::new())),
        },
    )
    .await
    .unwrap();
    assert!(empty_pinned.card.owned_pinned);
    assert!(empty_pinned.card.owned_names.is_empty());
    assert_eq!(empty_pinned.card.owned_sources, vec!["pinned".to_owned()]);

    // Clearing owned_names (null) restores auto-detection from next.config.mjs and cleans project-cards.json.
    let owns_reset = set_project_card(
        &core,
        SetProjectCardParams {
            project: portfolio.id.clone(),
            space_id: None,
            preview_project: None,
            mission: None,
            owned_names: Some(None),
        },
    )
    .await
    .unwrap();
    assert!(!owns_reset.card.owned_pinned);
    assert!(owns_reset
        .card
        .owned_names
        .contains(&"nodelike.com".to_owned()));
    assert_eq!(
        owns_reset.card.owned_sources,
        vec!["next.config.mjs".to_owned()]
    );

    // Verify SwishX org-fenced context stays isolated from Personal.
    let org_ctx = read_space_context(
        &core,
        SpaceContextParams {
            space_id: Some("space-swishx".into()),
            project: None,
        },
    )
    .await
    .unwrap()
    .expect("SwishX space exists");
    assert!(org_ctx.is_org_fenced);
    assert_eq!(org_ctx.org_id.as_deref(), Some("org-swishx"));
    assert_eq!(org_ctx.fenced_spaces, vec!["Personal".to_owned()]);
    assert!(org_ctx
        .chief_preview
        .contains("SwishX internal production secret policy"));
    assert!(!org_ctx.chief_preview.contains("benchnode"));
    assert!(!org_ctx.chief_preview.contains("Ask before buying a domain"));

    // Verify overrides persisted atomically to project-cards.json on disk.
    let saved_raw = std::fs::read_to_string(data.path().join(OVERRIDES_FILE)).unwrap();
    let saved: SavedOverrides = serde_json::from_str(&saved_raw).unwrap();
    assert!(
        saved.overrides.values().any(|ov| ov.owns.is_some()),
        "benchnode pinned owns should persist in project-cards.json"
    );
    assert!(
        !saved.overrides.values().any(|ov| ov.mission.is_some()),
        "cleared mission overrides should not remain in project-cards.json"
    );

    // Verify JSON RPC patch semantics: omitted leaves field untouched, null clears it.
    let clear_owns_json: SetProjectCardParams = serde_json::from_value(serde_json::json!({
        "project": benchnode.id,
        "ownedNames": null
    }))
    .unwrap();
    assert_eq!(clear_owns_json.mission, None);
    assert_eq!(clear_owns_json.owned_names, Some(None));
    let cleared = set_project_card(&core, clear_owns_json).await.unwrap();
    assert!(!cleared.card.owned_pinned);
    assert!(!cleared.card.mission_pinned);
    let saved_after: SavedOverrides =
        serde_json::from_str(&std::fs::read_to_string(data.path().join(OVERRIDES_FILE)).unwrap())
            .unwrap();
    assert!(
        saved_after.overrides.is_empty(),
        "clearing both overrides should prune empty project entry from project-cards.json"
    );
}
