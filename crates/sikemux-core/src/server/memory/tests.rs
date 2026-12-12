use super::*;

#[test]
fn every_kind_memory_add_offers_is_one_it_reads() {
    let tools: Value = serde_json::from_str(crate::cli::manifest::TOOLS).unwrap();
    let add = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "memory_add")
        .unwrap();
    let kinds = add["properties"]["kind"]["enum"].as_array().unwrap();
    assert!(!kinds.is_empty());
    for kind in kinds {
        params::<ToolAdd>(json!({ "kind": kind, "text": "kept" })).unwrap();
        params::<ToolAdd>(json!({
            "kind": kind,
            "text": "kept",
            "scope": "personal",
            "person": true
        }))
        .unwrap();
    }
}

#[test]
fn pii_helper_flags_emails_phones_and_addresses_without_code_false_positives() {
    use crate::sessions::asked::may_hold_pii;
    assert!(may_hold_pii("Work email is dev@sikemux.com"));
    assert!(may_hold_pii("Call +91 98765 43210 for urgent alerts"));
    assert!(may_hold_pii(
        "Registered address: 28 Flat No. 301 HSR Layout"
    ));
    assert!(!may_hold_pii("Ask @Chief before deploying to production"));
    assert!(!may_hold_pii(
        "Company docs in Vault as vault:vlt_c140a7b424f24f63995db7390174297d"
    ));
    assert!(!may_hold_pii(
        "Release 2026-11-29 lives in crates/sikemux-core/src/"
    ));
}

#[test]
fn terse_person_correction_passes_provenance_while_unrelated_rules_fail() {
    assert!(words_match_person_turn(
        &["Bruv neon bruv, not fable".to_owned()],
        "Always use Gemini 4 Neon via Antigravity for design consults, never Fable.",
    ));
    assert!(words_match_person_turn(
        &[
            "No bruv, should not be via antigravity bruv. claude via claude code harness bruv."
                .to_owned()
        ],
        "Design drawing is done by Claude Opus 5.5 via the Claude Code harness, never Claude via Antigravity.",
    ));
    assert!(words_match_person_turn(
        &["use mcp".to_owned()],
        "Always connect through the MCP server instead of raw CLI.",
    ));
    assert!(!words_match_person_turn(
        &[],
        "Use Gemini 4 Neon for consults.",
    ));
    assert!(!words_match_person_turn(
        &["ok sounds good".to_owned()],
        "Always add emojis to commit messages.",
    ));
    assert!(!words_match_person_turn(
        &["tool memory.add kind rule person true text In pi, commit messages say what changed in the present tense".to_owned()],
        "In pi, commit messages say what changed in the present tense (e.g. document RemoteWatcher, allow scripts to declare tools/console).",
    ));
}

#[test]
fn memory_delta_tracks_project_and_personal_changes_without_duplication() {
    let mem = Memory::new(None);
    let r0 = mem.revision();
    assert_eq!(r0, 1);

    let r1 = mem.record_change(
        Some("proj-a".to_owned()),
        "Rule #1 [pinned]: Use Gemini 4 Neon for consults.".to_owned(),
    );
    let r2 = mem.record_change(
        Some("proj-b".to_owned()),
        "Rule #2: Other project rule.".to_owned(),
    );
    let r3 = mem.record_change(None, "Rule #3: Personal cross-project rule.".to_owned());
    assert_eq!(r1, 2);
    assert_eq!(r2, 3);
    assert_eq!(r3, 4);

    let changes = mem.changes.locked();
    let for_a: Vec<&str> = changes
        .iter()
        .filter(|c| c.rev > r0 && c.project.as_deref().is_none_or(|owner| owner == "proj-a"))
        .map(|c| c.line.as_str())
        .collect();
    assert_eq!(
        for_a,
        vec![
            "Rule #1 [pinned]: Use Gemini 4 Neon for consults.",
            "Rule #3: Personal cross-project rule."
        ]
    );
}

#[tokio::test]
async fn org_project_memory_list_excludes_sensitive_personal_by_default_and_filters_set_aside() {
    use crate::server::ServerCore;

    let core = Core::new(Default::default(), None).unwrap();
    let project = "/tmp/org-memory-list-regression".to_owned();
    let agent = "agent-org-worker";
    let mk_learned = || Learned {
        agent: None,
        name: None,
        feed: None,
        turn: None,
        at: 1,
        with: None,
        person: None,
    };
    let mk_rule = |id: u64, text: &str, sensitive: bool| MemoryRule {
        id,
        text: text.to_owned(),
        learned: mk_learned(),
        was: None,
        moved: None,
        pinned: false,
        sensitive,
        supersedes: None,
        superseded_by: None,
        sync_id: None,
        updated_at: None,
        anchored_paths: Vec::new(),
        anchored_sha: None,
        stale: None,
    };

    {
        let mut state = core.memory().state.locked();
        state.keys.insert(project.clone(), project.clone());
        state
            .spaces
            .insert(project.clone(), "work-space".to_owned());
        state
            .space_orgs
            .insert("work-space".to_owned(), Some("org-acme".to_owned()));
        let personal = holding(&mut state, PERSONAL, Store::Personal).unwrap();
        personal
            .rules
            .push(mk_rule(10, "Personal sensitive passport note", true));
        personal.rules.push(mk_rule(
            11,
            "Personal non-sensitive style preference",
            false,
        ));
        personal.set_aside.push(now_check::SetAside {
            rule: mk_rule(12, "Set aside sensitive personal rule", true),
            commit: None,
            at: 1,
            by: "agent-other".to_owned(),
        });
    }

    // Default scope="all" in an org-bound space must omit sensitive personal entries and not taint read_private.
    let default_list = tool_list(
        &core,
        &HarnessRequest {
            id: "list-default".into(),
            method: "memory.list".into(),
            params: json!({}),
            project: project.clone(),
            agent_id: Some(agent.into()),
        },
    )
    .await
    .expect("default list succeeds");
    let rules = default_list["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules.first().unwrap()["id"], 11);
    assert!(default_list.get("setAside").is_none());
    assert!(!core.space().taint().state(agent).read_private);

    // scope="project" must never include personal set_aside or mark memory:personal/sensitive.
    let project_list = tool_list(
        &core,
        &HarnessRequest {
            id: "list-project".into(),
            method: "memory.list".into(),
            params: json!({ "scope": "project" }),
            project: project.clone(),
            agent_id: Some(agent.into()),
        },
    )
    .await
    .expect("project list succeeds");
    assert!(project_list.get("setAside").is_none());
    assert!(!core.space().taint().state(agent).read_private);

    // Explicit scope="personal" returns sensitive personal entries and marks read_private.
    let personal_list = tool_list(
        &core,
        &HarnessRequest {
            id: "list-personal".into(),
            method: "memory.list".into(),
            params: json!({ "scope": "personal" }),
            project,
            agent_id: Some(agent.into()),
        },
    )
    .await
    .expect("personal list succeeds");
    assert_eq!(personal_list["rules"].as_array().unwrap().len(), 2);
    assert_eq!(personal_list["setAside"].as_array().unwrap().len(), 1);
    assert!(core.space().taint().state(agent).read_private);
}

#[test]
fn polyrepo_memory_add_validates_against_all_shared_orgs() {
    let taint = crate::server::space::taint::TaintRegistry::default();
    let orgs = vec!["org-alpha".to_owned(), "org-beta".to_owned()];

    // Session holding org-alpha context must be blocked from writing to a polyrepo also shared with org-beta.
    taint.mark_org("agent-alpha", "org-alpha");
    let err = check_add_org_boundaries(&taint, "agent-alpha", None, None, &orgs, Store::Project)
        .unwrap_err();
    assert!(err.contains("org-beta"), "unexpected error: {err}");

    // Session holding org-beta context must also be blocked (not bypassed by checking only .first()).
    taint.mark_org("agent-beta", "org-beta");
    let err = check_add_org_boundaries(&taint, "agent-beta", None, None, &orgs, Store::Project)
        .unwrap_err();
    assert!(err.contains("org-alpha"), "unexpected error: {err}");

    // Writing to personal scope from a multi-org polyrepo is blocked.
    assert!(
        check_add_org_boundaries(&taint, "agent-clean", None, None, &orgs, Store::Personal)
            .is_err()
    );

    // Clean session with no cross-org taint succeeds on Store::Project.
    assert!(
        check_add_org_boundaries(&taint, "agent-clean", None, None, &orgs, Store::Project).is_ok()
    );
}
