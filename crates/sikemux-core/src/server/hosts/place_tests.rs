use super::*;
use crate::server::hosts::machine::{CliRoom, HostPressure};

fn link(id: &str, name: &str) -> StoredLink {
    StoredLink {
        id: id.to_owned(),
        name: name.to_owned(),
        platform: "linux".to_owned(),
        kind: None,
        linked_at: 0,
        last_seen: None,
        addresses: vec!["127.0.0.1:1".to_owned()],
    }
}

fn host_status(
    os: &str,
    cores: u32,
    ram_gb: u64,
    active_agents: u32,
    clis: &[(&str, u8)],
    tools: &[&str],
) -> HostStatus {
    HostStatus {
        protocol_gen: PROTOCOL_GEN,
        os: os.to_owned(),
        arch: "arm64".to_owned(),
        kind: None,
        cores,
        memory_total: ram_gb * GIB,
        memory_used: (ram_gb / 2) * GIB,
        disk_free: 200 * GIB,
        pressure: HostPressure::default(),
        active_agents,
        builds_in_use: 0,
        clis: clis
            .iter()
            .map(|(cli, room_pct)| CliRoom {
                cli: (*cli).to_owned(),
                room_pct: *room_pct,
            })
            .collect(),
        capabilities: vec!["desk".to_owned()],
        tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        heaviest_agent: None,
        browser_home: false,
    }
}

fn role_plan(
    role: &str,
    strict_cli: bool,
    entries: &[(&str, Option<&str>, Option<&str>)],
) -> PlacementPlan {
    PlacementPlan {
        role: Some(role.to_owned()),
        candidates: entries
            .iter()
            .map(|(cli, model, effort)| RoleCandidate {
                cli: (*cli).to_owned(),
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                provider: None,
            })
            .collect(),
        strict_cli,
    }
}

#[test]
fn single_idle_local_spawn_stays_local_even_with_chief_active() {
    let throne = host_status(
        "macos",
        10,
        32,
        1, // @Chief itself is active, but active_workers == 0
        &[("antigravity", 90), ("claude", 90)],
        &["cargo", "kache"],
    );
    let temple = host_status(
        "linux",
        16,
        32,
        0,
        &[("claude", 100), ("opencode", 100)],
        &["cargo"],
    );
    let plan = role_plan(
        "engineering",
        false,
        &[
            ("antigravity", Some("gemini-4-neon"), Some("high")),
            ("claude", None, Some("medium")),
        ],
    );
    let req = Requirements::default();
    let selected = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
        },
    )
    .expect("placement succeeds");

    assert!(selected.link.is_none());
    assert_eq!(selected.key, "this");
    assert_eq!(selected.chosen.cli, "antigravity");
    assert_eq!(selected.placed_because, "idle local host");
}

#[test]
fn parallel_burst_fans_out_to_idle_peers_at_zero_pressure() {
    let throne = host_status(
        "macos",
        10,
        32,
        2,
        &[("antigravity", 90), ("claude", 90)],
        &["cargo", "kache"],
    );
    let temple = host_status(
        "linux",
        16,
        32,
        0,
        &[("claude", 100), ("opencode", 100)],
        &["cargo"],
    );
    let nexus = host_status(
        "macos",
        8,
        8,
        0,
        &[("claude", 100), ("opencode", 100)],
        &["node"],
    );
    let plan = role_plan(
        "research",
        false,
        &[
            ("antigravity", Some("gemini-4-neon"), Some("high")),
            ("claude", None, Some("medium")),
        ],
    );
    let req = Requirements::default();

    // 2nd spawn while 1st is already pending locally -> bursts to idle temple
    let second = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 1,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple.clone(),
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "nexus".to_owned(),
                name: "nexus".to_owned(),
                link: Some(link("nexus", "nexus")),
                status: nexus.clone(),
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
        },
    )
    .expect("2nd spawn places on temple");

    assert_eq!(second.key, "temple");
    assert!(second.link.is_some());
    assert!(second.placed_because.starts_with("auto-burst across peers"));

    // 3rd spawn while temple also has 1 pending -> fans out to idle nexus
    let third = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne,
                warm_repo: true,
                active_load: 0,
                pending: 1,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple,
                warm_repo: false,
                active_load: 0,
                pending: 1,
            },
            HostInput {
                key: "nexus".to_owned(),
                name: "nexus".to_owned(),
                link: Some(link("nexus", "nexus")),
                status: nexus,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
        },
    )
    .expect("3rd spawn places on nexus");

    assert_eq!(third.key, "nexus");
    assert!(third.link.is_some());
}

#[test]
fn role_routing_falls_back_on_peer_while_explicit_cli_stays_strict() {
    let throne = host_status(
        "macos",
        10,
        32,
        2,
        &[("antigravity", 90), ("claude", 90)],
        &["cargo", "kache"],
    );
    let temple = host_status(
        "linux",
        16,
        32,
        0,
        &[("claude", 100), ("opencode", 100)],
        &["cargo"],
    );
    let req = Requirements::default();

    // Role without explicit cli falls back to claude on idle temple with its model + effort
    let role_chain = role_plan(
        "engineering",
        false,
        &[
            ("antigravity", Some("gemini-4-neon"), Some("high")),
            ("claude", Some("claude-sonnet-4-6"), Some("medium")),
        ],
    );
    let placed = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne.clone(),
                warm_repo: true,
                active_load: 1,
                pending: 0,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple.clone(),
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &role_chain,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
        },
    )
    .expect("role fallback places on temple");

    assert_eq!(placed.key, "temple");
    assert_eq!(placed.chosen.cli, "claude");
    assert_eq!(placed.chosen.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(placed.chosen.effort.as_deref(), Some("medium"));
    let resolved = placed.chosen.resolved_role.expect("resolved role present");
    assert_eq!(resolved.role, "engineering");
    assert_eq!(
        resolved.failover_from.as_deref(),
        Some("antigravity/gemini-4-neon(high)")
    );
    assert!(resolved.routed_because.contains("not signed in on temple"));

    // Explicit cli: "antigravity" stays strict and never switches temple to claude
    let strict_plan = role_plan(
        "engineering",
        true,
        &[("antigravity", Some("gemini-4-neon"), Some("high"))],
    );
    let strict = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne,
                warm_repo: true,
                active_load: 1,
                pending: 0,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &strict_plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
        },
    )
    .expect("strict cli stays on host that has it");

    assert_eq!(strict.key, "this");
    assert_eq!(strict.chosen.cli, "antigravity");
}

#[test]
fn heavy_build_guard_keeps_heavy_builds_off_8gb_peers_while_routing_light_work_there() {
    assert!(infer_heavy_build(
        "Fix auto-placement in crates/sikemux-core and run cargo clippy -p sikemux-core",
        Some("Fix host placement"),
        Some("engineering"),
    ));
    assert!(infer_heavy_build(
        "Run cargo test --workspace",
        None,
        Some("engineering"),
    ));
    assert!(!infer_heavy_build(
        "Run cargo test -p sikemux-wire and check protocol shapes",
        None,
        Some("engineering"),
    ));
    assert!(!infer_heavy_build(
        "Read crates/sikemux-core/src/server/hosts/place.rs and write a research summary",
        Some("Research placement"),
        Some("research"),
    ));
    assert!(!infer_heavy_build(
        "Update docs-site copy and run pnpm check",
        Some("Docs pass"),
        Some("writing"),
    ));

    let throne = host_status(
        "macos",
        10,
        32,
        2,
        &[("antigravity", 90), ("claude", 90)],
        &["cargo", "kache"],
    );
    let nexus = host_status("macos", 8, 8, 0, &[("claude", 100)], &["cargo", "node"]);
    let plan = role_plan(
        "engineering",
        false,
        &[
            ("antigravity", Some("gemini-4-neon"), Some("high")),
            ("claude", None, Some("medium")),
        ],
    );
    let req = Requirements::default();

    // Heavy build must stay off 8 GB nexus even when throne already has an active worker
    let heavy = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne.clone(),
                warm_repo: true,
                active_load: 1,
                pending: 0,
            },
            HostInput {
                key: "nexus".to_owned(),
                name: "nexus".to_owned(),
                link: Some(link("nexus", "nexus")),
                status: nexus.clone(),
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: true,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
        },
    )
    .expect("heavy build stays on 32 GB throne");
    assert_eq!(heavy.key, "this");

    // Light task goes straight to idle 8 GB nexus
    let light = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne,
                warm_repo: true,
                active_load: 1,
                pending: 0,
            },
            HostInput {
                key: "nexus".to_owned(),
                name: "nexus".to_owned(),
                link: Some(link("nexus", "nexus")),
                status: nexus,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
        },
    )
    .expect("light task bursts to idle nexus");
    assert_eq!(light.key, "nexus");
    assert_eq!(light.chosen.cli, "claude");
}

#[test]
fn os_affinity_routes_linux_tasks_to_linux_peer() {
    assert_eq!(
        infer_os_affinity("Fix Linux AppImage auto-restart on systemd", None),
        Some("linux")
    );
    assert_eq!(
        infer_os_affinity("Compare macOS and Linux updater flows", None),
        None
    );

    let throne = host_status("macos", 10, 32, 0, &[("antigravity", 90)], &["cargo"]);
    let temple = host_status("linux", 16, 32, 0, &[("claude", 100)], &["cargo"]);
    let plan = role_plan(
        "engineering",
        false,
        &[
            ("antigravity", Some("gemini-4-neon"), Some("high")),
            ("claude", None, Some("medium")),
        ],
    );
    let req = Requirements::default();
    let selected = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: Some("linux"),
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
        },
    )
    .expect("linux affinity routes to temple");

    assert_eq!(selected.key, "temple");
    assert_eq!(selected.chosen.cli, "claude");
    assert!(selected
        .placed_because
        .starts_with("auto-routed to linux peer"));
}
