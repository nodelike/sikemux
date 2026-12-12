use super::*;

fn registry() -> ManifestRegistry {
    ManifestRegistry::bundled().expect("bundled manifests")
}

fn manifest(rules: &str) -> String {
    format!(
        r#"{{
                "schemaVersion": 1,
                "id": "codex",
                "version": "test.1",
                "rules": [{rules}]
            }}"#
    )
}

#[test]
fn all_bundled_manifests_compile() {
    let registry = registry();
    assert_eq!(registry.summaries().len(), AgentKind::ALL.len());
    assert!(registry
        .summaries()
        .iter()
        .all(|summary| summary.warning.is_none()));
}

#[test]
fn bundled_fixtures_cover_every_state_family() {
    let registry = registry();
    assert_eq!(
        registry
            .detect(
                AgentKind::Claude,
                DetectionInput::screen("Do you want to proceed?\n1. Yes\nEsc to cancel")
            )
            .state,
        AgentDetectionState::Blocked
    );
    assert_eq!(
        registry
            .detect(
                AgentKind::Codex,
                DetectionInput::screen("• Working (12s · esc to interrupt)")
            )
            .state,
        AgentDetectionState::Working
    );
    assert_eq!(
        registry
            .detect(AgentKind::Hermes, DetectionInput::screen("✓ Ready\n> "))
            .state,
        AgentDetectionState::Idle
    );
    assert_eq!(
        registry
            .detect(AgentKind::Pi, DetectionInput::screen("Working..."))
            .state,
        AgentDetectionState::Working
    );
    assert_eq!(
        registry
            .detect(
                AgentKind::Opencode,
                DetectionInput::screen("△ Permission required\n↑↓ select · enter confirm")
            )
            .state,
        AgentDetectionState::Blocked
    );
    assert_eq!(
        registry
            .detect(
                AgentKind::Omp,
                DetectionInput::screen("Working... esc to interrupt")
            )
            .state,
        AgentDetectionState::Working
    );
    assert_eq!(
        registry
            .detect(
                AgentKind::Grok,
                DetectionInput::screen("Allow once · Always allow · Deny\nEnter to confirm")
            )
            .state,
        AgentDetectionState::Blocked
    );
}

#[test]
fn no_match_is_an_explicit_idle_fallback() {
    let detection = registry().detect(
        AgentKind::Codex,
        DetectionInput::screen("unrecognized live UI"),
    );
    assert_eq!(detection.state, AgentDetectionState::Idle);
    assert_eq!(detection.confidence, DetectionConfidence::Fallback);
    assert_eq!(detection.source, DetectionSource::Fallback);
    assert_eq!(
        detection.fallback_reason.as_deref(),
        Some(DEFAULT_KNOWN_AGENT_IDLE_FALLBACK)
    );
}

#[test]
fn priority_and_nested_gate_semantics_are_deterministic() {
    let json = manifest(
        r#"
                {
                    "id": "low",
                    "state": "idle",
                    "priority": 1,
                    "gate": { "contains": ["match"] }
                },
                {
                    "id": "high",
                    "state": "working",
                    "priority": 20,
                    "gate": {
                        "contains": ["match"],
                        "all": [{ "any": [{ "regex": ["w[io]n"] }, { "contains": ["fallback"] }] }],
                        "not": [{ "contains": ["blocked"] }]
                    }
                }
            "#,
    );
    let loaded = compile_manifest(&json, AgentKind::Codex, bundled_source()).expect("compile");
    let registry = ManifestRegistry {
        manifests: HashMap::from([(AgentKind::Codex, loaded)]),
        override_dir: None,
    };
    assert_eq!(
        registry
            .detect(AgentKind::Codex, DetectionInput::screen("MATCH win"))
            .matched_rule
            .as_deref(),
        Some("high")
    );
    assert_eq!(
        registry
            .detect(
                AgentKind::Codex,
                DetectionInput::screen("match win blocked")
            )
            .matched_rule
            .as_deref(),
        Some("low")
    );
}

#[test]
fn line_regex_matches_one_complete_line() {
    let json = manifest(
        r#"{
                "id": "line",
                "state": "blocked",
                "gate": { "lineRegex": ["^exact line$"] }
            }"#,
    );
    let loaded = compile_manifest(&json, AgentKind::Codex, bundled_source()).expect("compile");
    let registry = ManifestRegistry {
        manifests: HashMap::from([(AgentKind::Codex, loaded)]),
        override_dir: None,
    };
    assert_eq!(
        registry
            .detect(
                AgentKind::Codex,
                DetectionInput::screen("before\nexact line\nafter")
            )
            .state,
        AgentDetectionState::Blocked
    );
}

#[test]
fn regions_keep_incidental_scrollback_out_of_blocker_rules() {
    let json = manifest(
        r#"{
                "id": "bottom",
                "state": "blocked",
                "region": "bottomNonEmptyLines(2)",
                "gate": { "contains": ["allow command?"] }
            }"#,
    );
    let loaded = compile_manifest(&json, AgentKind::Codex, bundled_source()).expect("compile");
    let registry = ManifestRegistry {
        manifests: HashMap::from([(AgentKind::Codex, loaded)]),
        override_dir: None,
    };
    let screen = "old transcript: Allow command?\nline\ncurrent prompt\nready";
    assert_eq!(
        registry
            .detect(AgentKind::Codex, DetectionInput::screen(screen))
            .state,
        AgentDetectionState::Idle
    );
}

#[test]
fn osc_regions_are_first_class_evidence() {
    let detection = registry().detect(
        AgentKind::Codex,
        DetectionInput {
            recent_screen: "",
            osc_title: "Action Required — Codex",
            osc_progress: "",
        },
    );
    assert_eq!(detection.state, AgentDetectionState::Blocked);
    assert_eq!(detection.evidence.region.as_deref(), Some("oscTitle"));
}

#[test]
fn skip_state_update_is_explicit_and_cannot_claim_visible_evidence() {
    let good = manifest(
        r#"{
                "id": "viewer",
                "state": "unknown",
                "skipStateUpdate": true,
                "gate": { "contains": ["transcript viewer"] }
            }"#,
    );
    let loaded = compile_manifest(&good, AgentKind::Codex, bundled_source()).expect("compile");
    let registry = ManifestRegistry {
        manifests: HashMap::from([(AgentKind::Codex, loaded)]),
        override_dir: None,
    };
    assert!(
        registry
            .detect(
                AgentKind::Codex,
                DetectionInput::screen("transcript viewer")
            )
            .skip_state_update
    );

    let bad = manifest(
        r#"{
                "id": "viewer",
                "state": "unknown",
                "skipStateUpdate": true,
                "visibleIdle": true,
                "gate": { "contains": ["transcript viewer"] }
            }"#,
    );
    assert!(compile_manifest(&bad, AgentKind::Codex, bundled_source()).is_err());
}

#[test]
fn strict_schema_rejects_unknown_fields_and_duplicate_ids() {
    let unknown = r#"{
            "schemaVersion": 1,
            "id": "codex",
            "version": "test",
            "surprise": true,
            "rules": [{"id":"one","state":"idle","gate":{"contains":["x"]}}]
        }"#;
    assert!(compile_manifest(unknown, AgentKind::Codex, bundled_source()).is_err());

    let duplicate = manifest(
        r#"
                {"id":"same","state":"idle","gate":{"contains":["x"]}},
                {"id":"same","state":"working","gate":{"contains":["y"]}}
            "#,
    );
    assert!(compile_manifest(&duplicate, AgentKind::Codex, bundled_source()).is_err());
}

#[test]
fn invalid_regex_and_unbounded_regions_are_rejected() {
    let regex = manifest(r#"{"id":"bad","state":"idle","gate":{"regex":["("]}}"#);
    assert!(compile_manifest(&regex, AgentKind::Codex, bundled_source()).is_err());
    let region = manifest(
        r#"{"id":"bad","state":"idle","region":"bottomNonEmptyLines(5000)","gate":{"contains":["x"]}}"#,
    );
    assert!(compile_manifest(&region, AgentKind::Codex, bundled_source()).is_err());
}

#[test]
fn valid_local_override_wins_and_reload_is_atomic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("codex.json");
    fs::write(
        &path,
        manifest(r#"{"id":"override","state":"blocked","gate":{"contains":["local-ready"]}}"#),
    )
    .expect("write override");

    let mut registry = ManifestRegistry::with_override_dir(dir.path()).expect("registry");
    assert_eq!(
        registry
            .detect(AgentKind::Codex, DetectionInput::screen("local-ready"))
            .matched_rule
            .as_deref(),
        Some("override")
    );
    assert_eq!(
        registry.summaries()[1].source.kind,
        ManifestSourceKind::LocalOverride
    );

    fs::write(&path, "not json").expect("break override");
    let report = registry.reload().expect("reload");
    assert!(!report.warnings.is_empty());
    assert_eq!(
        registry.summaries()[1].source.kind,
        ManifestSourceKind::Bundled
    );
}

#[test]
fn invalid_override_falls_back_without_affecting_other_agents() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("claude.json"), "{}").expect("write invalid override");
    let registry = ManifestRegistry::with_override_dir(dir.path()).expect("registry");
    let claude = registry
        .summaries()
        .into_iter()
        .find(|summary| summary.agent == AgentKind::Claude)
        .expect("claude");
    assert_eq!(claude.source.kind, ManifestSourceKind::Bundled);
    assert!(claude.warning.is_some());
    assert_eq!(
        registry
            .detect(
                AgentKind::Codex,
                DetectionInput::screen("• Working (1s · esc to interrupt)")
            )
            .state,
        AgentDetectionState::Working
    );
}

#[test]
fn explain_reports_rule_evidence_and_bounds_preview() {
    let screen = format!("{}\nAllow command?", "x".repeat(REGION_PREVIEW_CHARS + 100));
    let explain = registry().explain(AgentKind::Codex, DetectionInput::screen(&screen));
    let blocker = explain
        .evaluated_rules
        .iter()
        .find(|rule| rule.id == "command_approval")
        .expect("blocker rule");
    assert!(blocker.matched);
    assert!(blocker.evidence.region_preview.chars().count() <= REGION_PREVIEW_CHARS + 1);
    assert!(blocker.evidence.any_gate_matches > 0);
}
