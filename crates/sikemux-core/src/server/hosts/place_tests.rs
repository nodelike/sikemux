use super::*;
use crate::server::hosts::machine::{CliRoom, HostPressure};
use crate::server::workspace_state::WorkspaceParts;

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
        shed: None,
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
                auth_expired: false,
                auth_verified_at: None,
            })
            .collect(),
        capabilities: vec!["desk".to_owned()],
        tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        heaviest_agent: None,
        browser_home: false,
        browser_headless: false,
        tailnet_id: None,
        addresses: Vec::new(),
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("strict cli stays on host that has it");

    assert_eq!(strict.key, "this");
    assert_eq!(strict.chosen.cli, "antigravity");
}

#[test]
fn heavy_build_guard_keeps_heavy_builds_off_8gb_peers_while_routing_light_work_there() {
    let profile = crate::tasks::config::ComputeProfile {
        heavy_patterns: vec!["crates/app-core".into(), "mobile/ios".into()],
        light_packages: vec!["thin-wire".into()],
    };
    assert!(infer_heavy_build(
        "Fix auto-placement and run cargo clippy -p app-core",
        Some("Fix host placement"),
        Some("engineering"),
    ));
    assert!(infer_heavy_build(
        "Run cargo test --workspace",
        None,
        Some("engineering"),
    ));
    assert!(infer_heavy_build_with_profile(
        "Implement streaming in crates/app-core",
        Some("Core change"),
        Some("deep"),
        Some(&profile),
    ));
    assert!(!infer_heavy_build_with_profile(
        "Run cargo test -p thin-wire and check protocol shapes",
        None,
        Some("deep"),
        Some(&profile),
    ));
    assert!(!infer_heavy_build_with_profile(
        "Read crates/app-core/src/place.rs and write a research summary",
        Some("Research placement"),
        Some("fast"),
        Some(&profile),
    ));
    assert!(!infer_heavy_build(
        "Update docs copy and run pnpm check",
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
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
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("linux affinity routes to temple");

    assert_eq!(selected.key, "temple");
    assert_eq!(selected.chosen.cli, "claude");
    assert!(selected
        .placed_because
        .starts_with("auto-routed to linux peer"));
}

#[test]
fn placement_skips_auth_expired_cli_and_walks_fallback_or_healthy_host() {
    let mut nexus = host_status("macos", 8, 8, 0, &[("claude", 0), ("codex", 100)], &[]);
    nexus.clis[0].auth_expired = true;
    let mut temple = host_status("linux", 16, 32, 0, &[("claude", 0)], &["cargo"]);
    temple.clis[0].auth_expired = true;
    let throne = host_status("macos", 10, 32, 1, &[("claude", 90)], &["cargo"]);

    // Strict claude plan skips expired nexus & temple and lands on healthy throne.
    let claude_only = role_plan("engineering", true, &[("claude", None, Some("high"))]);
    let req = Requirements::default();
    let selected = select_host(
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
            mode: AutoMode::Explicit,
            plan: &claude_only,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("skips auth-expired peers and picks healthy host");
    assert_eq!(selected.key, LOCAL_KEY);
    assert_eq!(selected.chosen.cli, "claude");

    // Role fallback walks past expired claude to codex on nexus.
    let fallback = role_plan(
        "engineering",
        false,
        &[("claude", None, None), ("codex", None, None)],
    );
    let walked = select_host(
        vec![HostInput {
            key: "nexus".to_owned(),
            name: "nexus".to_owned(),
            link: Some(link("nexus", "nexus")),
            status: nexus,
            warm_repo: false,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Explicit,
            plan: &fallback,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("walks fallback to codex");
    assert_eq!(walked.key, "nexus");
    assert_eq!(walked.chosen.cli, "codex");

    // When all hosts have claude auth-expired on a strict claude plan, rejection says why.
    let err = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple,
            warm_repo: false,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Explicit,
            plan: &claude_only,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .err()
    .expect("strict claude rejects expired host");
    assert!(
        err.to_string().contains("claude auth expired"),
        "unexpected error: {err}"
    );
}

#[test]
fn machines_auth_expired_tracks_and_auto_recovers() {
    use crate::server::hosts::machine::{
        is_auth_expired_error, is_failure_report_with_auth_expired, Machines,
    };

    assert!(is_auth_expired_error(
        "Failed to authenticate: this login reached its time limit and cannot be renewed. Run claude auth login to sign in again."
    ));
    assert!(is_failure_report_with_auth_expired(
        "Its turn failed: Failed to authenticate: this login reached its time limit and cannot be renewed. Run claude auth login."
    ));
    assert!(!is_failure_report_with_auth_expired(
        "Finished its turn and wrote:\n\nFixed Failed to authenticate: this login reached its time limit"
    ));
    assert!(!is_auth_expired_error(
        "Claude Code can't use your Claude subscription, usually because a payment is past due"
    ));

    let machines = Machines::default();
    let healthy = host_status("linux", 16, 32, 0, &[("claude", 100), ("codex", 80)], &[]);
    machines.record_status_at("temple".into(), healthy.clone(), 100);
    assert_eq!(
        machines.get("temple").unwrap().cli_room("claude"),
        Some(100)
    );

    // Relayed turn failure marks (temple, claude) auth-expired immediately.
    machines.mark_auth_expired("temple", "claude", 1_000);
    let after_fail = machines.get("temple").unwrap();
    assert!(after_fail.is_cli_auth_expired("claude"));
    assert_eq!(after_fail.cli_room("claude"), None);
    assert_eq!(after_fail.cli_room("codex"), Some(80));

    // In-flight stale status requested BEFORE failure does NOT prematurely clear it.
    machines.record_status_at("temple".into(), healthy.clone(), 900);
    assert!(machines
        .get("temple")
        .unwrap()
        .is_cli_auth_expired("claude"));

    // Peer reporting auth_expired=true upgrades to peer_reported; peer later reporting healthy clears it.
    let mut peer_expired = healthy.clone();
    peer_expired.clis[0].auth_expired = true;
    peer_expired.clis[0].room_pct = 0;
    machines.record_status_at("temple".into(), peer_expired, 1_100);
    assert!(machines
        .get("temple")
        .unwrap()
        .is_cli_auth_expired("claude"));

    let mut peer_recovered = healthy.clone();
    peer_recovered.clis[0].auth_verified_at = Some(2_000);
    machines.record_status_at("temple".into(), peer_recovered, 2_100);
    let recovered = machines.get("temple").unwrap();
    assert!(!recovered.is_cli_auth_expired("claude"));
    assert_eq!(recovered.cli_room("claude"), Some(100));

    // Observed failure also auto-recovers via verified timestamp advance, successful turn, or reconnect.
    machines.mark_auth_expired("temple", "claude", 3_000);
    let mut verified_newer = healthy.clone();
    verified_newer.clis[0].auth_verified_at = Some(3_500);
    machines.record_status_at("temple".into(), verified_newer, 3_600);
    assert!(!machines
        .get("temple")
        .unwrap()
        .is_cli_auth_expired("claude"));

    machines.mark_auth_expired("temple", "claude", 4_000);
    assert!(machines.clear_auth_expired("temple", "claude"));
    assert_eq!(
        machines.get("temple").unwrap().cli_room("claude"),
        Some(100)
    );

    machines.mark_auth_expired("temple", "claude", 5_000);
    machines.clear_host_auth_expired("temple");
    assert_eq!(
        machines.get("temple").unwrap().cli_room("claude"),
        Some(100)
    );
}

#[test]
fn host_summaries_surface_auth_expired_instead_of_ok() {
    use crate::server::ServerCore;
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.hosts()
        .machines
        .mark_auth_expired(LOCAL_KEY, "claude", 1_000);
    let local = status_here(&core);
    assert!(local.is_cli_auth_expired("claude"));
    assert_eq!(local.cli_room("claude"), None);

    // Compact format used by agent_list and band format used by sikemux://for-agent/hosts.
    let claude = local
        .clis
        .iter()
        .find(|entry| entry.cli == "claude")
        .expect("auth-expired claude appears in status_here.clis");
    assert!(claude.auth_expired);
    assert_eq!(claude.room_pct, 0);

    // Auto-recovery on verified auth clears local auth-expired immediately.
    core.hosts()
        .machines
        .note_auth_verified(LOCAL_KEY, "claude", 2_000);
    assert!(!status_here(&core).is_cli_auth_expired("claude"));
}

#[tokio::test]
async fn custom_model_provider_auth_error_does_not_poison_host_cli_auth_expired() {
    use crate::server::activity::{Activity, ActivityCore};
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(project_dir.path().to_owned()),
    )
    .await
    .expect("add project");

    let routed = serde_json::json!({
        "id": "agent-omlx",
        "provider": "opencode",
        "modelProvider": "omlx",
        "model": "sikemux-omlx/qwen4-abliterated",
        "project": project.id,
        "cwd": project.path,
        "title": "omlx worker",
        "permissionMode": "auto",
    })
    .as_object()
    .cloned()
    .expect("routed agent");
    core.workspaces()
        .put_agent_draft(routed)
        .expect("put routed");

    core.note_activity("agent-omlx", Activity::Problem("OAuth token has expired"));
    assert!(
        !status_here(&core).is_cli_auth_expired("opencode"),
        "routed custom-provider auth error must not poison host opencode:auth-expired"
    );

    let native = serde_json::json!({
        "id": "agent-native",
        "provider": "opencode",
        "project": project.id,
        "cwd": project.path,
        "title": "native worker",
        "permissionMode": "auto",
    })
    .as_object()
    .cloned()
    .expect("native agent");
    core.workspaces()
        .put_agent_draft(native)
        .expect("put native");

    core.note_activity("agent-native", Activity::Problem("OAuth token has expired"));
    assert!(
        status_here(&core).is_cli_auth_expired("opencode"),
        "native opencode auth error still marks host opencode:auth-expired"
    );
}

#[test]
fn select_host_returns_needs_sign_in_only_when_matching_peer_lacks_auth() {
    let local_mac = host_status("macos", 10, 32, 0, &[("claude", 100)], &["cargo"]);
    let mut temple_expired = host_status("linux", 16, 32, 0, &[("claude", 0)], &["cargo"]);
    temple_expired.clis[0].auth_expired = true;
    let plan = role_plan("engineering", true, &[("claude", None, None)]);
    let linux_req = Requirements {
        os: Some("linux"),
        ..Default::default()
    };

    // Case A: matching linux peer has expired claude auth -> PlaceError::NeedsSignIn (reauth).
    let err = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local_mac.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple_expired,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &linux_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .err()
    .expect("must fail when only matching linux peer has expired auth");
    match err {
        PlaceError::NeedsSignIn(needed) => {
            assert_eq!(needed.link.name, "temple");
            assert_eq!(needed.cli, "claude");
            assert!(needed.auth_expired);
        }
        PlaceError::Other(other) => panic!("expected NeedsSignIn, got Other: {other}"),
    }

    // Case B: matching linux peer lacks signed-in codex -> PlaceError::NeedsSignIn (auth_expired=false).
    let temple_no_codex = host_status("linux", 16, 32, 0, &[("claude", 100)], &["cargo"]);
    let codex_plan = role_plan("engineering", true, &[("codex", None, None)]);
    let err = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple_no_codex,
            warm_repo: true,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &codex_plan,
            req: &linux_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .err()
    .expect("must fail when codex is not signed in on temple");
    match err {
        PlaceError::NeedsSignIn(needed) => {
            assert_eq!(needed.link.name, "temple");
            assert_eq!(needed.cli, "codex");
            assert!(!needed.auth_expired);
        }
        PlaceError::Other(other) => panic!("expected NeedsSignIn, got Other: {other}"),
    }

    // Case C: matching linux peer is signed in at 0% quota room -> PlaceError::Other (NOT NeedsSignIn!).
    let temple_zero_room = host_status("linux", 16, 32, 0, &[("claude", 0)], &["cargo"]);
    let err = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple_zero_room,
            warm_repo: true,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &linux_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .err()
    .expect("must fail on 0% quota room");
    assert!(
        matches!(err, PlaceError::Other(_)),
        "0% quota room must never emit a sign-in card, got: {err:?}"
    );

    // Case D: peer missing required capability -> PlaceError::Other (NOT NeedsSignIn).
    let gpu_req = Requirements {
        capabilities: vec!["gpu".into()],
        ..Default::default()
    };
    let temple_no_gpu = host_status("linux", 16, 32, 0, &[], &["cargo"]);
    let err = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple_no_gpu,
            warm_repo: true,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "gpu",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &gpu_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .err()
    .expect("must fail when no peer has gpu capability");
    assert!(
        matches!(err, PlaceError::Other(_)),
        "missing host capability must not emit a sign-in card, got: {err:?}"
    );
}

#[test]
fn classify_remote_auth_refusal_handles_new_and_legacy_peer_messages() {
    use crate::server::hosts::spawn::{classify_remote_auth_refusal, RemoteAuthIssue};

    assert_eq!(
        classify_remote_auth_refusal("@Otter did not start on nexus: codex is not set up there"),
        Some(RemoteAuthIssue::MissingCli)
    );
    assert_eq!(
        classify_remote_auth_refusal("@Otter did not start on temple: claude auth expired there"),
        Some(RemoteAuthIssue::AuthExpired)
    );
    assert_eq!(
        classify_remote_auth_refusal("@Otter did not start on nexus: claude is signed out there"),
        Some(RemoteAuthIssue::SignedOut)
    );
    assert_eq!(
        classify_remote_auth_refusal(
            "@Otter did not start on nexus: claude is signed in to no account there; the person signs in from Sikemux's Settings on that host"
        ),
        Some(RemoteAuthIssue::SignedOut)
    );
    assert_eq!(
        classify_remote_auth_refusal("@Otter did not start on nexus: branch already exists"),
        None
    );
}

#[test]
fn small_ram_host_enforces_single_worker_concurrency_cap_for_builds_and_engineering() {
    let mut temple = host_status("linux", 8, 8, 0, &[("antigravity", 100)], &["cargo"]);
    temple.memory_total = 7_886_422_016; // 7.34 GiB like temple
    let throne = host_status("macos", 10, 32, 0, &[("antigravity", 100)], &["cargo"]);
    let eng_plan = role_plan(
        "engineering",
        false,
        &[("antigravity", Some("gemini-4-neon"), Some("high"))],
    );
    let linux_req = Requirements {
        os: Some("linux"),
        ..Default::default()
    };

    // First engineering/heavy build lands on idle 7.34 GiB temple when targeting Linux.
    let first = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple.clone(),
            warm_repo: true,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &eng_plan,
            req: &linux_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: true,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("idle small-RAM Linux host takes first build");
    assert_eq!(first.key, "temple");

    // Second concurrent engineering worker / build must be rejected on busy <=8 GiB temple.
    let second = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple.clone(),
            warm_repo: true,
            active_load: 1,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &eng_plan,
            req: &linux_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: true,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    );
    let err = second
        .err()
        .expect("busy <=8 GiB host must reject a second concurrent heavy build");
    assert!(
        matches!(&err, PlaceError::Other(msg) if msg.contains("<=8 GB RAM concurrency cap")),
        "expected concurrency cap rejection, got: {err:?}"
    );

    // With a 32 GiB host available and temple running an active build, engineering work routes to throne.
    let mut temple_building = temple.clone();
    temple_building.builds_in_use = 1;
    let spilled = select_host(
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
                status: temple_building,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &eng_plan,
            req: &Requirements::default(),
            inferred_caps: &[],
            inferred_os: Some("linux"),
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("spills off busy <=8 GiB host onto 32 GiB host");
    assert_eq!(spilled.key, "this");

    // Light role without heavy build is still allowed on temple when it has a non-build worker.
    let research_plan = role_plan(
        "research",
        false,
        &[("antigravity", Some("gemini-4-neon"), Some("high"))],
    );
    let light = select_host(
        vec![HostInput {
            key: "temple".to_owned(),
            name: "temple".to_owned(),
            link: Some(link("temple", "temple")),
            status: temple,
            warm_repo: true,
            active_load: 1,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &research_plan,
            req: &linux_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("light role still allowed on <=8 GiB host");
    assert_eq!(light.key, "temple");
}

#[test]
fn browser_and_vault_work_stays_on_local_desk_host_under_elevated_pressure() {
    let mut throne = host_status(
        "macos",
        10,
        32,
        2,
        &[("antigravity", 90), ("claude", 90)],
        &["cargo", "node"],
    );
    throne.browser_home = true;
    throne.capabilities = vec!["browser".to_owned(), "desk".to_owned()];
    throne.pressure.memory = PressureLevel::Elevated;
    throne.pressure.disk = PressureLevel::Elevated;

    let mut temple = host_status(
        "linux",
        16,
        32,
        0,
        &[("antigravity", 100), ("claude", 100)],
        &["cargo", "node"],
    );
    temple.capabilities.clear();
    temple.browser_home = false;

    let mut sanctum = host_status(
        "macos",
        10,
        32,
        0,
        &[("antigravity", 100), ("claude", 100)],
        &["cargo", "node"],
    );
    sanctum.browser_home = true;
    sanctum.capabilities = vec!["browser".to_owned(), "desk".to_owned()];

    let plan = role_plan(
        "ops",
        false,
        &[("antigravity", Some("gemini-4-neon"), Some("high"))],
    );

    let make_hosts = || {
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
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "sanctum".to_owned(),
                name: "sanctum".to_owned(),
                link: Some(link("sanctum", "sanctum")),
                status: sanctum.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
        ]
    };

    // Exact #3580 scenario: Gmail + browser + Vault inspection under elevated local pressure
    // must stay on the local desk host instead of bursting to headless temple or idle sanctum.
    let kyc_caps = infer_interactive_caps(
        "Inspect Gmail and complete OVH KYC using the signed-in browser and Vault (vault_list / vault_fill).",
        Some("OVH KYC check"),
    );
    assert!(kyc_caps.contains(&"browser"), "got {kyc_caps:?}");
    assert!(kyc_caps.contains(&"vault"), "got {kyc_caps:?}");

    for mode in [AutoMode::Omitted, AutoMode::Explicit] {
        let selected = select_host(
            make_hosts(),
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode,
                plan: &plan,
                req: &Requirements::default(),
                inferred_caps: &kyc_caps,
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::Elevated,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
                execution_policy: None,
                org_id: None,
                target_repo_uncloned: false,
                target_repo_has_remote_url: false,
                repo_alias: None,
            },
        )
        .expect("browser/vault task should stay local");
        assert_eq!(
            selected.key, LOCAL_KEY,
            "mode={mode:?} burst to {} ({})",
            selected.key, selected.placed_because
        );
        assert!(
            selected.placed_because.contains("kept on local desk host"),
            "unexpected reason: {}",
            selected.placed_because
        );
    }

    // Plain Gmail-only or Vault-only prompts are also caught and kept on local desk.
    let gmail_caps = infer_interactive_caps("Check Gmail for the verification email", None);
    assert_eq!(gmail_caps, vec!["browser"]);
    let vault_caps = infer_interactive_caps(
        "Look up the registration details in Vault (vault:vlt_123)",
        None,
    );
    assert_eq!(vault_caps, vec!["vault"]);

    // Non-browser/non-vault work still auto-bursts off elevated local pressure onto idle peers.
    let plain_caps =
        infer_interactive_caps("Refactor the SQLite query planner in crates/core", None);
    assert!(plain_caps.is_empty(), "unexpected caps: {plain_caps:?}");
    let burst = select_host(
        make_hosts(),
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &Requirements::default(),
            inferred_caps: &plain_caps,
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::Elevated,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("plain coding task should still burst");
    assert_ne!(
        burst.key, LOCAL_KEY,
        "plain task should burst off elevated local"
    );

    // Explicit OS selector (`linux`) still lands on temple even when the prompt uses browser/vault.
    let linux_req = Requirements {
        os: Some("linux"),
        ..Requirements::default()
    };
    let explicit_linux = select_host(
        make_hosts(),
        Vec::new(),
        &SelectParams {
            selector_label: "linux",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &linux_req,
            inferred_caps: &kyc_caps,
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::Elevated,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 1,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("explicit linux selector should still route to temple");
    assert_eq!(explicit_linux.key, "temple");
}

#[test]
fn zero_repo_managed_project_routes_to_warm_peer_when_local_lacks_repo() {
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
    let selected = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: throne,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "temple".to_owned(),
                name: "temple".to_owned(),
                link: Some(link("temple", "temple")),
                status: temple,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &Requirements::default(),
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "macos",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("warm peer should be selected when local lacks repo");

    assert_eq!(selected.key, "temple");
    assert!(selected.link.is_some());
    assert!(
        selected.placed_because.contains("peer has repo checkout"),
        "expected warm-peer checkout placement reason, got: {}",
        selected.placed_because
    );
}

#[test]
fn headless_browser_placement_and_selector_rules() {
    // 1. `browser-headless` is a recognized capability selector.
    let Some(Selector::Match(headless_req)) = Selector::parse("browser-headless") else {
        panic!("browser-headless selector should parse");
    };
    assert_eq!(headless_req.capabilities, vec!["browser-headless"]);

    let mut temple = host_status("linux", 16, 32, 0, &[("claude", 100)], &["cargo"]);
    temple.capabilities = vec!["browser-headless".to_owned()];
    temple.browser_headless = true;

    let plan = role_plan("research", false, &[("claude", None, Some("medium"))]);

    // 2. Standalone headless host satisfies inferred `needs_any_browser` when no desktop home exists.
    let any_browser_req = Requirements {
        needs_any_browser: true,
        ..Requirements::default()
    };
    let standalone = select_host(
        vec![HostInput {
            key: LOCAL_KEY.to_owned(),
            name: "temple".to_owned(),
            link: None,
            status: temple.clone(),
            warm_repo: true,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Omitted,
            plan: &plan,
            req: &any_browser_req,
            inferred_caps: &["browser"],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "linux",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("standalone headless host should satisfy inferred browser need");
    assert_eq!(standalone.key, LOCAL_KEY);

    // 3. Explicit desktop `browser-home` selector still rejects headless-only host.
    let Some(Selector::Match(desktop_only_req)) = Selector::parse("browser-home") else {
        panic!("browser-home selector should parse");
    };
    let rejected = select_host(
        vec![HostInput {
            key: LOCAL_KEY.to_owned(),
            name: "temple".to_owned(),
            link: None,
            status: temple.clone(),
            warm_repo: true,
            active_load: 0,
            pending: 0,
        }],
        Vec::new(),
        &SelectParams {
            selector_label: "browser-home",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &desktop_only_req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "linux",
            local_active_load: 0,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    );
    assert!(
        rejected.is_err(),
        "explicit browser-home must reject headless-only host"
    );

    // 4. Desktop browser_home (+25) still outscores headless-only (+10) when both are idle peers.
    let mut throne = host_status("macos", 16, 32, 0, &[("claude", 100)], &["cargo"]);
    throne.capabilities = vec!["desk".to_owned(), "browser".to_owned()];
    throne.browser_home = true;
    let empty_local = host_status("linux", 4, 8, 2, &[("claude", 100)], &["cargo"]);
    let preferred = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "shed-worker".to_owned(),
                link: None,
                status: empty_local,
                warm_repo: false,
                active_load: 2,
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
            HostInput {
                key: "throne".to_owned(),
                name: "throne".to_owned(),
                link: Some(link("throne", "throne")),
                status: throne,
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
            req: &any_browser_req,
            inferred_caps: &["browser"],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "linux",
            local_active_load: 2,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("peer selection with both desktop and headless hosts");
    assert_eq!(
        preferred.key, "throne",
        "awake desktop Browser Home should outscore headless-only peer"
    );
}

fn shed_status(
    org_id: &str,
    shed_id: &str,
    drain_state: sikemux_view::device::ShedDrainState,
    clis: &[(&str, u8)],
) -> HostStatus {
    let mut status = host_status("linux", 16, 32, 0, clis, &["cargo", "git"]);
    status.kind = Some(sikemux_view::device::HostKind::Server);
    status.shed = Some(sikemux_view::device::ShedMeta {
        shed_id: shed_id.to_owned(),
        org_id: org_id.to_owned(),
        org_name: "Acme".to_owned(),
        always_on: true,
        drain_state,
        policy_version: Some(1),
    });
    status
}

#[test]
fn execution_policy_and_draining_shed_rules_are_enforced() {
    use sikemux_view::device::ShedDrainState;

    let local = host_status("macos", 10, 32, 0, &[("claude", 100)], &["cargo"]);
    let active_shed = shed_status(
        "org-1",
        "shed-eu-1",
        ShedDrainState::Active,
        &[("claude", 100)],
    );
    let draining_shed = shed_status(
        "org-1",
        "shed-eu-2",
        ShedDrainState::Draining,
        &[("claude", 100)],
    );
    let other_org_shed = shed_status(
        "org-2",
        "shed-us-1",
        ShedDrainState::Active,
        &[("claude", 100)],
    );
    let plan = role_plan("engineering", false, &[("claude", None, Some("medium"))]);
    let req = Requirements::default();

    // 1. ShedOnly: rejects local, draining shed, and wrong-org shed; picks healthy matching shed.
    let shed_only = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-drain".to_owned(),
                name: "shed-drain".to_owned(),
                link: Some(link("shed-drain", "shed-drain")),
                status: draining_shed.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-other".to_owned(),
                name: "shed-other".to_owned(),
                link: Some(link("shed-other", "shed-other")),
                status: other_org_shed,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-ok".to_owned(),
                name: "shed-ok".to_owned(),
                link: Some(link("shed-ok", "shed-ok")),
                status: active_shed.clone(),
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
            execution_policy: Some(ProjectExecutionPolicy::ShedOnly),
            org_id: Some("org-1"),
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("ShedOnly selects healthy matching org shed");
    assert_eq!(shed_only.key, "shed-ok");

    // 2. ShedOnly with only local + draining shed fails cleanly with actionable message.
    let err = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-drain".to_owned(),
                name: "shed-drain".to_owned(),
                link: Some(link("shed-drain", "shed-drain")),
                status: draining_shed.clone(),
                warm_repo: true,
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
            execution_policy: Some(ProjectExecutionPolicy::ShedOnly),
            org_id: Some("org-1"),
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .err()
    .expect("ShedOnly must fail when no healthy matching org shed is online");
    assert!(
        err.to_string().contains("shed_only") && err.to_string().contains("draining"),
        "expected actionable shed_only + draining message, got: {err}"
    );

    // 3. ShedPreferred: bypasses idle-local fast-path and picks healthy matching shed ahead of local.
    let preferred = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-ok".to_owned(),
                name: "shed-ok".to_owned(),
                link: Some(link("shed-ok", "shed-ok")),
                status: active_shed,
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
            execution_policy: Some(ProjectExecutionPolicy::ShedPreferred),
            org_id: Some("org-1"),
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("ShedPreferred ranks healthy shed ahead of idle local");
    assert_eq!(preferred.key, "shed-ok");
    assert!(preferred.placed_because.contains("org shed preferred"));

    // 4. ShedPreferred falls back to local when the only Org Shed is draining.
    let fallback = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-drain".to_owned(),
                name: "shed-drain".to_owned(),
                link: Some(link("shed-drain", "shed-drain")),
                status: draining_shed,
                warm_repo: true,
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
            execution_policy: Some(ProjectExecutionPolicy::ShedPreferred),
            org_id: Some("org-1"),
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("ShedPreferred falls back to local when Shed is draining");
    assert_eq!(fallback.key, LOCAL_KEY);
}

#[test]
fn mixed_multi_repo_uncloned_target_routes_to_warm_peer_or_shed_autoclone() {
    use sikemux_view::device::ShedDrainState;

    let local = host_status("macos", 10, 32, 0, &[("claude", 100)], &["cargo"]);
    let peer = host_status("linux", 16, 32, 0, &[("claude", 100)], &["cargo"]);
    let shed = shed_status(
        "org-1",
        "shed-eu-1",
        ShedDrainState::Active,
        &[("claude", 100)],
    );
    let plan = role_plan("engineering", false, &[("claude", None, Some("medium"))]);
    let req = Requirements::default();

    // Case 1: warm peer beats cold shed under policy Any; local is never chosen.
    let to_peer = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local.clone(),
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "peer-warm".to_owned(),
                name: "peer-warm".to_owned(),
                link: Some(link("peer-warm", "peer-warm")),
                status: peer.clone(),
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-cold".to_owned(),
                name: "shed-cold".to_owned(),
                link: Some(link("shed-cold", "shed-cold")),
                status: shed.clone(),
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
            execution_policy: Some(ProjectExecutionPolicy::Any),
            org_id: Some("org-1"),
            target_repo_uncloned: true,
            target_repo_has_remote_url: true,
            repo_alias: Some("terraform"),
        },
    )
    .expect("routes uncloned repo to warm peer");
    assert_eq!(to_peer.key, "peer-warm");

    // Case 2: no warm peer -> cold non-shed peer rejected, healthy org shed chosen for auto-clone.
    let to_shed = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.to_owned(),
                name: "this".to_owned(),
                link: None,
                status: local,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "peer-cold".to_owned(),
                name: "peer-cold".to_owned(),
                link: Some(link("peer-cold", "peer-cold")),
                status: peer,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "shed-cold".to_owned(),
                name: "shed-cold".to_owned(),
                link: Some(link("shed-cold", "shed-cold")),
                status: shed,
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
            execution_policy: Some(ProjectExecutionPolicy::Any),
            org_id: Some("org-1"),
            target_repo_uncloned: true,
            target_repo_has_remote_url: true,
            repo_alias: Some("terraform"),
        },
    )
    .expect("routes uncloned repo to healthy org shed for auto-clone");
    assert_eq!(to_shed.key, "shed-cold");
    assert!(to_shed.placed_because.contains("org shed auto-clone"));
}

#[test]
fn read_only_worker_is_exempt_from_disk_pressure_rejection() {
    let mut low_disk = host_status("darwin", 12, 32, 0, &[("claude", 100)], &[]);
    low_disk.disk_free = 2 * GIB;
    low_disk.pressure.disk = PressureLevel::Severe;

    let build_req = Requirements::default();
    assert!(
        host_constraint_reason(&low_disk, &build_req)
            .is_some_and(|why| why.contains("disk pressure severe")),
        "write/build workers must still respect severe disk pressure"
    );

    let ro_req = Requirements {
        read_only: true,
        ..Requirements::default()
    };
    assert_eq!(
        host_constraint_reason(&low_disk, &ro_req),
        None,
        "read-only shared workers must be exempt from disk pressure gates"
    );

    // Severe memory pressure still blocks read-only workers too.
    low_disk.pressure.memory = PressureLevel::Severe;
    assert!(host_constraint_reason(&low_disk, &ro_req).is_some());
}

#[test]
fn read_only_git_repo_sweep_requires_warm_repo_on_remote_peers() {
    let local_status = host_status("darwin", 8, 16, 2, &[("claude", 100)], &[]);
    let cold_peer_status = host_status("linux", 16, 64, 0, &[("claude", 100)], &[]);
    let warm_peer_status = host_status("linux", 16, 64, 0, &[("claude", 100)], &[]);

    let req = Requirements {
        read_only: true,
        require_warm_repo: true,
        ..Requirements::default()
    };
    let plan = role_plan("leaf", false, &[("claude", None, None)]);

    // When only a cold remote peer is available alongside local, the cold peer is rejected and
    // placement keeps the read-only git repo sweep local instead of sending to a cold peer.
    let kept_local = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.into(),
                name: "this".into(),
                link: None,
                status: local_status.clone(),
                warm_repo: true,
                active_load: 2,
                pending: 0,
            },
            HostInput {
                key: "peer-cold".into(),
                name: "Cold Peer".into(),
                link: Some(link("peer-cold", "Cold Peer")),
                status: cold_peer_status.clone(),
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "darwin",
            local_active_load: 2,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("cold peer rejected, local selected");
    assert_eq!(kept_local.key, LOCAL_KEY);

    // When a warm remote peer IS available, placement can burst to the warm peer.
    let bursted_warm = select_host(
        vec![
            HostInput {
                key: LOCAL_KEY.into(),
                name: "this".into(),
                link: None,
                status: local_status,
                warm_repo: true,
                active_load: 2,
                pending: 0,
            },
            HostInput {
                key: "peer-cold".into(),
                name: "Cold Peer".into(),
                link: Some(link("peer-cold", "Cold Peer")),
                status: cold_peer_status,
                warm_repo: false,
                active_load: 0,
                pending: 0,
            },
            HostInput {
                key: "peer-warm".into(),
                name: "Warm Peer".into(),
                link: Some(link("peer-warm", "Warm Peer")),
                status: warm_peer_status,
                warm_repo: true,
                active_load: 0,
                pending: 0,
            },
        ],
        Vec::new(),
        &SelectParams {
            selector_label: "auto",
            mode: AutoMode::Explicit,
            plan: &plan,
            req: &req,
            inferred_caps: &[],
            inferred_os: None,
            heavy_build: false,
            local_pressure: PressureLevel::None,
            local_builds: 0,
            local_os: "darwin",
            local_active_load: 2,
            execution_policy: None,
            org_id: None,
            target_repo_uncloned: false,
            target_repo_has_remote_url: false,
            repo_alias: None,
        },
    )
    .expect("warm peer selected");
    assert_eq!(bursted_warm.key, "peer-warm");
}
