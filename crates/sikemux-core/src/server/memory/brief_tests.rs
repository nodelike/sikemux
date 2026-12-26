use super::*;
use crate::server::memory::Held;
use sikemux_view::memory::{Knowledge, MemoryRule};

fn person_learned(at: u64) -> Learned {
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

fn agent_learned(at: u64) -> Learned {
    Learned {
        agent: Some("agent-1".to_owned()),
        name: Some("Otter".to_owned()),
        feed: None,
        turn: None,
        at,
        with: None,
        person: None,
    }
}

#[test]
fn personal_slot_enforces_caps_pins_first_and_isolates_agent_notes() {
    let mut state = State::default();
    let mut personal = Held::new(PERSONAL, Store::Personal);
    for i in 1..=20u64 {
        personal.rules.push(MemoryRule {
            id: i,
            text: format!("Personal rule {i}"),
            sensitive: false,
            learned: person_learned(i),
            was: None,
            moved: None,
            pinned: i == 19,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        });
    }
    personal.rules.push(MemoryRule {
        id: 99,
        text: "Agent-noted personal preference".to_owned(),
        sensitive: false,
        learned: agent_learned(99),
        was: None,
        moved: None,
        pinned: false,
        supersedes: None,
        superseded_by: None,
        sync_id: None,
        updated_at: None,
        anchored_paths: Vec::new(),
        anchored_sha: None,
        stale: None,
    });
    for i in 1..=12u64 {
        personal.knowledge.push(Knowledge {
            id: 100 + i,
            text: format!("Personal fact {i}"),
            about: Vec::new(),
            sensitive: false,
            check: None,
            learned: person_learned(100 + i),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned: i == 11,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
        });
    }
    state.held.insert(PERSONAL.to_owned(), personal);

    let block = collect_personal(&state, None, true);
    assert_eq!(
        block.lines.len(),
        20 + 1 + MAX_PERSONAL_FACTS,
        "personal block must keep all global personal rules and pinned facts, capping only non-pinned facts"
    );
    assert_eq!(block.lines[0], "- #19 Personal rule 19");
    assert_eq!(block.lines[20], "- #111 [pinned] Personal fact 11");
    assert_eq!(block.agent_notes.len(), 1);
    assert!(block.agent_notes[0].contains("Agent-noted personal preference"));
    assert!(!block
        .lines
        .iter()
        .any(|line| line.contains("Agent-noted personal preference")));
}

#[test]
fn format_decision_omits_why_rationale_and_clips_long_text() {
    let decision = Decision {
        id: 388,
        text: "Ship the 4 Sikemux product token/quota cuts surfaced by @Hakari's audit. "
            .repeat(4),
        why: Some("Long multi-paragraph rationale explaining every single measurement and alternative considered over 72 hours.".repeat(4)),
        goal: None,
        learned: agent_learned(10),
        was: None,
        retired: None,
        restored: None,
        asked: None,
        holder: None,
        pinned: true,
        supersedes: None,
        superseded_by: None,
        anchored_paths: Vec::new(),
        anchored_sha: None,
        stale: None,
    };
    let line = format_decision(&decision, None);
    assert!(line.starts_with("- #388 [pinned] "), "{line}");
    assert!(line.ends_with(" (@Otter)"), "{line}");
    assert!(
        !line.contains("multi-paragraph rationale"),
        "brief must omit decision why paragraphs: {line}"
    );
    assert!(
        line.chars().count() <= MAX_DECISION_CHARS + 32,
        "decision line must stay compact: {} chars",
        line.chars().count()
    );
}

#[test]
fn cap_lines_enforces_worker_and_chief_char_and_count_budgets() {
    let long_notes: Vec<String> = (1..=30u64)
        .map(|id| {
            agent_note(
                id,
                &format!("Detailed note #{id} about unrelated GST/Udyam/DUNS/Vault business metadata that repeats across steps. {}", "x".repeat(250)),
                &agent_learned(id),
            )
        })
        .collect();
    for note in &long_notes {
        assert!(
            note.chars().count() <= MAX_NOTE_CHARS + 24,
            "single note exceeded clip: {}",
            note.chars().count()
        );
    }

    let (worker, worker_omitted) = cap_lines(
        long_notes.clone(),
        MAX_WORKER_AGENT_NOTES,
        MAX_WORKER_AGENT_NOTES_CHARS,
        more_notes_hint,
    );
    assert!(worker_omitted > 0);
    assert!(worker.len() <= MAX_WORKER_AGENT_NOTES + 1);
    assert!(worker.last().unwrap().contains("more in memory_list"));
    let worker_body_chars: usize = worker[..worker.len() - 1]
        .iter()
        .map(|line| line.chars().count() + 1)
        .sum();
    assert!(
        worker_body_chars <= MAX_WORKER_AGENT_NOTES_CHARS + 1,
        "worker agent notes exceeded char budget: {worker_body_chars}"
    );

    let (chief, chief_omitted) = cap_lines(
        long_notes,
        MAX_CHIEF_AGENT_NOTES,
        MAX_CHIEF_AGENT_NOTES_CHARS,
        more_notes_hint,
    );
    assert!(chief_omitted > 0);
    assert!(chief.len() > worker.len());
    assert!(chief.len() <= MAX_CHIEF_AGENT_NOTES + 1);
    assert!(chief.last().unwrap().contains("more in memory_list"));
}

#[tokio::test]
async fn org_section_stays_within_its_budget_and_org_notes_ride_the_notes_lane() {
    use crate::server::ServerCore as _;

    let core = Core::new(Default::default(), None).unwrap();
    let project = "/tmp/acme-api";
    {
        let mut state = core.memory().state.locked();
        let shared = super::super::org::Shared::wide("org-acme", "Acme", "member-me", true, true);
        let key = shared.key();
        state.wide.insert("org-acme".to_owned(), shared);
        state.keys.insert(project.to_owned(), project.to_owned());
        state
            .spaces
            .insert(project.to_owned(), "space-acme".to_owned());
        (state.space_orgs).insert("space-acme".to_owned(), Some("org-acme".to_owned()));
        let mut wide = Held::new(&key, Store::Org);
        for id in 1..=20u64 {
            wide.rules.push(MemoryRule {
                id,
                text: format!(
                    "Org rule {id}: {}",
                    "every service ships behind a flag ".repeat(4)
                ),
                sensitive: false,
                learned: person_learned(id),
                was: None,
                moved: None,
                pinned: false,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
                stale: None,
            });
        }
        wide.knowledge.push(Knowledge {
            id: 50,
            text: "Kafka consumers in billing lag during the nightly reindex".to_owned(),
            about: Vec::new(),
            sensitive: false,
            check: None,
            learned: agent_learned(50),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
        });
        state.held.insert(key.clone(), wide);
        core.memory().save(&mut state, &key);
    }
    let reader = Reader {
        project: project.to_owned(),
        goal: None,
        read: "why does kafka lag in billing".to_owned(),
        task: "why does kafka lag in billing".to_owned(),
        on_board: Vec::new(),
        is_chief: false,
    };
    let brief = body(&core, reader).unwrap();
    let org = (brief.split("\n\n"))
        .find(|section| section.starts_with("Org (Acme):"))
        .expect("an Org section");
    let lines = org.strip_prefix("Org (Acme):\n").unwrap();
    assert!(
        lines.chars().count() <= MAX_ORG_CHARS,
        "{} chars",
        lines.chars().count()
    );
    assert!(lines.ends_with("more of the org's in memory_list scope org)"));
    assert!(
        !brief.contains("Rules:\n- #1 "),
        "org rules stay out of the project's Rules"
    );
    let notes = (brief.split("\n\n")).find(|section| section.starts_with(AGENT_NOTES));
    assert!(notes.is_some_and(|notes| notes.contains("#50")), "{brief}");
}

fn test_rule(id: u64, text: String, at: u64, pinned: bool) -> MemoryRule {
    MemoryRule {
        id,
        text,
        sensitive: false,
        learned: person_learned(at),
        was: None,
        moved: None,
        pinned,
        supersedes: None,
        superseded_by: None,
        sync_id: None,
        updated_at: None,
        anchored_paths: Vec::new(),
        anchored_sha: None,
        stale: None,
    }
}

fn test_knowledge(id: u64, text: String, about: Vec<String>, at: u64, pinned: bool) -> Knowledge {
    Knowledge {
        id,
        text,
        about,
        sensitive: false,
        check: None,
        learned: person_learned(at),
        was: None,
        checked: None,
        stale: None,
        moved: None,
        pinned,
        supersedes: None,
        superseded_by: None,
        sync_id: None,
        updated_at: None,
        anchored_paths: Vec::new(),
        anchored_sha: None,
    }
}

#[test]
fn binding_rules_enforce_deterministic_char_cap_priority_and_overflow_pointer() {
    let mut state = State::default();
    let project = "/tmp/rules-budget-project";
    state.keys.insert(project.to_owned(), project.to_owned());

    let mut held = Held::new(project, Store::Project);
    for i in 1..=40u64 {
        let padding = "r".repeat(260);
        held.rules.push(test_rule(
            i,
            format!("Project invariant #{i}: keep latency low {padding}"),
            i,
            matches!(i, 5 | 35),
        ));
    }
    state.held.insert(project.to_owned(), held);

    let first = collect_binding_rules(&state, project, true);
    let second = collect_binding_rules(&state, project, true);
    assert_eq!(
        first.lines, second.lines,
        "rules brief must be deterministic for KV-cache stability"
    );
    assert!(
        first.dropped > 0,
        "expected overflow beyond MAX_RULES_CHARS"
    );
    let body_lines = &first.lines[..first.lines.len() - 1];
    let body_chars: usize = body_lines
        .iter()
        .enumerate()
        .map(|(idx, line)| line.chars().count() + usize::from(idx > 0))
        .sum();
    assert!(
        body_chars <= MAX_RULES_CHARS,
        "rules body exceeded MAX_RULES_CHARS: {body_chars} > {MAX_RULES_CHARS}"
    );
    // Pinned rules lead (newest pinned first), followed by newest human rules.
    assert!(
        body_lines[0].starts_with("- #35 "),
        "newest pinned rule must lead: {}",
        body_lines[0]
    );
    assert!(
        body_lines[1].starts_with("- #5 "),
        "older pinned rule must follow newest pinned: {}",
        body_lines[1]
    );
    assert!(
        body_lines[2].starts_with("- #40 "),
        "newest non-pinned rule must follow pinned rules: {}",
        body_lines[2]
    );
    let hint = first.lines.last().unwrap();
    assert!(
        hint.contains(&format!("{} older", first.dropped)) && hint.contains("memory_list"),
        "expected overflow pointer to memory_list: {hint}"
    );

    // Personal slot must also stay bounded under MAX_PERSONAL_CHARS when personal rules grow large.
    let mut personal = Held::new(PERSONAL, Store::Personal);
    for i in 1..=35u64 {
        personal.rules.push(test_rule(
            1_000 + i,
            format!("Personal rule #{i}: {}", "p".repeat(260)),
            i,
            i == 30,
        ));
    }
    state.held.insert(PERSONAL.to_owned(), personal);
    let personal_block = collect_personal(&state, None, true);
    assert!(personal_block.dropped_non_pinned > 0);
    assert!(personal_block.lines[0].starts_with("- #1030 "));
    assert!(personal_block.lines.last().unwrap().contains("memory_list"));
    let personal_body_chars: usize = personal_block.lines[..personal_block.lines.len() - 1]
        .iter()
        .enumerate()
        .map(|(idx, line)| line.chars().count() + usize::from(idx > 0))
        .sum();
    assert!(
        personal_body_chars <= MAX_PERSONAL_CHARS,
        "personal block exceeded MAX_PERSONAL_CHARS: {personal_body_chars}"
    );
}

#[test]
fn polyrepo_knowledge_enforces_global_max_knowledge_cap_across_applying_stores() {
    let mut state = State::default();
    let project = "/tmp/polyrepo-root";
    state.keys.insert(project.to_owned(), project.to_owned());

    let mut own = Held::new(project, Store::Project);
    for i in 1..=5u64 {
        own.knowledge.push(test_knowledge(
            i,
            format!("Project fact #{i}"),
            Vec::new(),
            i,
            false,
        ));
    }
    state.held.insert(project.to_owned(), own);

    let mut shared_entries = Vec::new();
    for (repo_idx, child) in ["repo-a", "repo-b", "repo-c"].iter().enumerate() {
        let shared =
            super::super::org::Shared::for_test("org-1", &format!("proj-{child}"), Some(child));
        let key = shared.key();
        let mut org_held = Held::new(&key, Store::Org);
        let base = ((repo_idx as u64) + 1) * 100;
        for j in 1..=10u64 {
            org_held.knowledge.push(test_knowledge(
                base + j,
                format!("{child} shared fact #{j}"),
                Vec::new(),
                base + j,
                false,
            ));
        }
        if *child == "repo-c" {
            org_held.knowledge.push(test_knowledge(
                999,
                "repo-c billing webhook retries with exponential backoff".to_owned(),
                vec!["billing".to_owned()],
                1,
                false,
            ));
        }
        state.held.insert(key, org_held);
        shared_entries.push(shared);
    }
    state.shared.insert(project.to_owned(), shared_entries);

    let block = collect_knowledge(
        &state,
        project,
        &HashSet::new(),
        "investigate billing webhook retry",
        true,
        &HashSet::new(),
        0,
    );
    // 5 project + 30 org general + 1 matched = 36 candidates -> globally capped at MAX_KNOWLEDGE (12) + 1 hint.
    assert_eq!(
        block.lines.len(),
        MAX_KNOWLEDGE + 1,
        "non-pinned knowledge must cap globally at MAX_KNOWLEDGE across polyrepos, got {:?}",
        block.lines
    );
    assert_eq!(block.dropped, 36 - MAX_KNOWLEDGE);
    assert!(
        block.lines[0].contains("#999"),
        "task-matched org knowledge should lead: {}",
        block.lines[0]
    );
    // Project store (most specific) must occupy the next 5 slots before unmatched org stores.
    for slot in &block.lines[1..6] {
        assert!(
            slot.contains("Project fact #"),
            "most-specific project store must precede unmatched org stores: {slot}"
        );
    }
    let hint = block.lines.last().unwrap();
    assert!(
        hint.contains("24 more knowledge entries in memory_list"),
        "expected global overflow count in hint: {hint}"
    );
}

#[tokio::test]
async fn turn1_static_prefix_precedes_on_board_stays_immutable_and_respects_hard_caps() {
    use crate::server::ServerCore as _;

    let core = Core::new(Default::default(), None).unwrap();
    let project = "/tmp/kv-prefix-scale-project";
    {
        let mut state = core.memory().state.locked();
        state.keys.insert(project.to_owned(), project.to_owned());

        // Add two org-wide stores with 10 non-pinned facts each to verify the global
        // org_non_pinned_knowledge cap does not reset per store.
        let wide_a = super::super::org::Shared::wide("org-a", "OrgA", "member-1", true, true);
        let wide_b = super::super::org::Shared::wide("org-b", "OrgB", "member-1", true, true);
        let key_a = wide_a.key();
        let key_b = wide_b.key();
        state.wide.insert("org-a".to_owned(), wide_a);
        state.wide.insert("org-b".to_owned(), wide_b);
        state
            .spaces
            .insert(project.to_owned(), "space-scale".to_owned());
        state
            .space_orgs
            .insert("space-scale".to_owned(), Some("org-a".to_owned()));
        let repo_b = super::super::org::Shared::for_test("org-b", "repo-b", None);
        state.shared.insert(project.to_owned(), vec![repo_b]);

        let mut held_a = Held::new(&key_a, Store::Org);
        let mut held_b = Held::new(&key_b, Store::Org);
        for i in 1..=10u64 {
            held_a.knowledge.push(test_knowledge(
                20_000 + i,
                format!("OrgA wide fact #{i}"),
                Vec::new(),
                i,
                false,
            ));
            held_b.knowledge.push(test_knowledge(
                30_000 + i,
                format!("OrgB wide fact #{i}"),
                Vec::new(),
                i,
                false,
            ));
        }
        state.held.insert(key_a.clone(), held_a);
        state.held.insert(key_b.clone(), held_b);

        // Populate 5,000+ entries including overflowing rules, pinned decisions, pinned knowledge,
        // and tagged entries to trigger the 1-line-per-topic catalog.
        let mut own = Held::new(project, Store::Project);
        for i in 1..=40u64 {
            own.rules.push(test_rule(
                i,
                format!("Core binding rule #{i}: {}", "r".repeat(200)),
                i,
                i <= 5,
            ));
        }
        for i in 1..=15u64 {
            own.knowledge.push(test_knowledge(
                1_000 + i,
                format!("Pinned architecture invariant #{i}: {}", "k".repeat(120)),
                vec![format!("crates/mod-{}", i % 5)],
                i,
                true,
            ));
        }
        for i in 1..=5_000u64 {
            own.knowledge.push(test_knowledge(
                50_000 + i,
                format!("Scaled knowledge item #{i} about subsystem"),
                vec![format!("topic-{}", i % 25)],
                i,
                false,
            ));
        }
        for i in 1..=15u64 {
            own.decisions.push(Decision {
                id: 2_000 + i,
                text: format!("Pinned architecture decision #{i}: {}", "d".repeat(120)),
                why: Some("Long rationale omitted from brief.".to_owned()),
                goal: None,
                learned: person_learned(i),
                was: None,
                retired: None,
                restored: None,
                asked: None,
                holder: None,
                pinned: true,
                supersedes: None,
                superseded_by: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
                stale: None,
            });
        }
        state.held.insert(project.to_owned(), own);
        core.memory().save(&mut state, project);
    }

    let brief_turn_a = body(
        &core,
        Reader {
            project: project.to_owned(),
            goal: None,
            read: "investigate billing latency".to_owned(),
            task: "investigate billing latency".to_owned(),
            on_board: vec!["The goal, card #100: Ship v1".to_owned()],
            is_chief: false,
        },
    )
    .expect("brief A");

    let brief_turn_b = body(
        &core,
        Reader {
            project: project.to_owned(),
            goal: None,
            read: "fix oauth token refresh".to_owned(),
            task: "fix oauth token refresh".to_owned(),
            on_board: vec!["The goal, card #999: Refactor auth".to_owned()],
            is_chief: false,
        },
    )
    .expect("brief B");

    let (prefix_a, _) = brief_turn_a
        .split_once("The goal, card #100:")
        .expect("on_board in brief A");
    let (prefix_b, _) = brief_turn_b
        .split_once("The goal, card #999:")
        .expect("on_board in brief B");

    assert_eq!(
        prefix_a, prefix_b,
        "Turn-1 static prefix must stay byte-identical when on_board/task changes"
    );
    assert!(
        prefix_a.contains("Rules:")
            && prefix_a.contains("Pinned decisions:")
            && prefix_a.contains("Pinned knowledge:")
            && prefix_a.contains("Research mirror (read-only):")
            && prefix_a.contains("$SIKEMUX_RESEARCH_DIR")
            && prefix_a.contains("INDEX.md")
            && prefix_a.contains("page(show, derivedFrom)"),
        "static prefix must include Rules, Pinned decisions, Pinned knowledge, and frozen Research mirror pointer before on_board: {prefix_a}"
    );
    assert!(
        !prefix_a.contains("Topics (pull details via memory_list):"),
        "dynamic topic catalog must be replaced by frozen static mirror pointer: {prefix_a}"
    );
    assert!(
        prefix_a.trim_end().chars().count() <= MAX_STATIC_PREFIX_CHARS,
        "static prefix exceeded MAX_STATIC_PREFIX_CHARS: {} > {MAX_STATIC_PREFIX_CHARS}",
        prefix_a.trim_end().chars().count()
    );

    let pinned_dec_section = prefix_a
        .split("\n\n")
        .find(|s| s.starts_with("Pinned decisions:"))
        .expect("Pinned decisions section");
    let pinned_dec_items = pinned_dec_section
        .lines()
        .skip(1)
        .filter(|line| !line.contains("more in memory_list"))
        .count();
    assert!(
        pinned_dec_items <= MAX_PINNED_DECISIONS,
        "pinned decisions exceeded MAX_PINNED_DECISIONS: {pinned_dec_items}"
    );

    let pinned_know_section = prefix_a
        .split("\n\n")
        .find(|s| s.starts_with("Pinned knowledge:"))
        .expect("Pinned knowledge section");
    let pinned_know_items = pinned_know_section
        .lines()
        .skip(1)
        .filter(|line| !line.contains("more knowledge"))
        .count();
    assert!(
        pinned_know_items <= MAX_PINNED_KNOWLEDGE,
        "pinned knowledge exceeded MAX_PINNED_KNOWLEDGE: {pinned_know_items}"
    );
}

#[tokio::test]
async fn dynamic_tail_and_jit_enforce_budgets_glob_matching_and_live_goals() {
    use crate::server::ServerCore as _;

    let core = Core::new(Default::default(), None).unwrap();
    let project = "/tmp/phase2-budget-repo";
    {
        let mut state = core.memory().state.locked();
        let mut own = Held::new(project, Store::Project);
        own.rules.push(MemoryRule {
            id: 1,
            text: "Keep static prefix immutable across turns.".to_owned(),
            sensitive: false,
            learned: person_learned(100),
            was: None,
            moved: None,
            pinned: true,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        });
        for i in 2..=30u64 {
            own.knowledge.push(Knowledge {
                id: i,
                text: format!(
                    "Memory subsystem detail #{i}: {}",
                    "verbose operational context ".repeat(14)
                ),
                about: vec!["crates/sikemux-core/src/**".to_owned()],
                sensitive: false,
                check: None,
                learned: person_learned(100 + i),
                was: None,
                checked: None,
                stale: None,
                moved: None,
                pinned: false,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: vec!["crates/sikemux-core/src/server/memory/*.rs".to_owned()],
                anchored_sha: None,
            });
        }
        for i in 100..=120u64 {
            own.rules.push(MemoryRule {
                id: i,
                text: format!(
                    "Agent note #{i} covering memory subsystem: {}",
                    "detailed note body ".repeat(12)
                ),
                sensitive: false,
                learned: agent_learned(200 + i),
                was: None,
                moved: None,
                pinned: false,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: vec!["crates/sikemux-core/src/**".to_owned()],
                anchored_sha: None,
                stale: None,
            });
        }
        state.held.insert(project.to_owned(), own);
        core.memory().save(&mut state, project);
    }

    let rendered = body(
        &core,
        Reader {
            project: project.to_owned(),
            goal: None,
            read: "crates/sikemux-core/src/server/memory/db.rs".to_owned(),
            task: "crates/sikemux-core/src/server/memory/db.rs".to_owned(),
            on_board: vec!["The goal, card #7: Phase 2".to_owned()],
            is_chief: false,
        },
    )
    .expect("brief");
    let (_, dynamic_tail) = rendered
        .split_once("The goal, card #7: Phase 2\n\n")
        .expect("dynamic tail after on_board");
    assert!(
        dynamic_tail.chars().count() <= MAX_DYNAMIC_TAIL_CHARS_WORKER + 128,
        "dynamic tail must stay bounded under worker budget: {} chars",
        dynamic_tail.chars().count()
    );

    // JIT glob matching + strict MAX_JIT_CHARS cap + undelivered entries remain available
    let jit1 = jit_for_paths(
        &core,
        "agent-jit-test",
        project,
        &["crates/sikemux-core/src/server/memory/db.rs".to_owned()],
    )
    .expect("first glob-matched JIT batch");
    assert!(
        jit1.chars().count() <= MAX_JIT_CHARS,
        "JIT sideband exceeded MAX_JIT_CHARS: {} > {MAX_JIT_CHARS}",
        jit1.chars().count()
    );
    let jit2 = jit_for_paths(
        &core,
        "agent-jit-test",
        project,
        &["crates/sikemux-core/src/server/memory/db.rs".to_owned()],
    );
    assert!(
        jit2.is_some(),
        "entries deferred by JIT cap should still be deliverable on a later turn"
    );

    // Dangling goal ID is omitted from rendered decision lines when live_goals lacks it
    let dangling = Decision {
        id: 77,
        text: "Keep SQLite WAL enabled".to_owned(),
        why: None,
        goal: Some(999),
        learned: agent_learned(500),
        was: None,
        retired: None,
        restored: None,
        asked: None,
        holder: None,
        pinned: true,
        supersedes: None,
        superseded_by: None,
        anchored_paths: Vec::new(),
        anchored_sha: None,
        stale: None,
    };
    let live: HashSet<u64> = [10].into_iter().collect();
    let line = format_decision_live(&dangling, None, Some(&live));
    assert!(
        !line.contains("[goal #999]"),
        "dangling goal tag must not appear in brief: {line}"
    );
    let live_with_goal: HashSet<u64> = [999].into_iter().collect();
    let line_live = format_decision_live(&dangling, None, Some(&live_with_goal));
    assert!(
        line_live.contains("[goal #999]"),
        "live goal tag should appear when goal card is active: {line_live}"
    );
}

#[test]
fn more_hints_are_count_free_for_prefix_cache_stability() {
    for (label, small, large) in [
        ("notes", more_notes_hint(1), more_notes_hint(420)),
        (
            "decisions",
            more_decisions_hint(2),
            more_decisions_hint(549),
        ),
        ("personal", more_personal_hint(1), more_personal_hint(99)),
        ("space", more_space_hint(1), more_space_hint(99)),
        ("org", more_org_hint(1), more_org_hint(99)),
        (
            "pinned_knowledge",
            more_pinned_knowledge_hint(1),
            more_pinned_knowledge_hint(99),
        ),
    ] {
        assert_eq!(small, large, "{label} hint must be count-free");
        assert!(
            small.contains("memory_list"),
            "{label} hint must point to memory_list: {small}"
        );
        assert!(
            !small.chars().any(|ch| ch.is_ascii_digit()),
            "{label} hint must not embed volatile counts: {small}"
        );
    }
}

#[test]
fn cap_lines_stays_byte_identical_when_omitted_count_grows() {
    let make_notes = |count: u64| -> Vec<String> {
        (1..=count)
            .map(|id| agent_note(id, &format!("Stable note #{id}"), &agent_learned(id)))
            .collect()
    };
    let (capped_20, omitted_20) = cap_lines(
        make_notes(20),
        MAX_WORKER_AGENT_NOTES,
        MAX_WORKER_AGENT_NOTES_CHARS,
        more_notes_hint,
    );
    let (capped_80, omitted_80) = cap_lines(
        make_notes(80),
        MAX_WORKER_AGENT_NOTES,
        MAX_WORKER_AGENT_NOTES_CHARS,
        more_notes_hint,
    );
    assert!(omitted_20 > 0 && omitted_80 > omitted_20);
    assert_eq!(
        capped_20, capped_80,
        "capped pinned prefix must remain byte-identical as omitted note counts grow"
    );
}

#[test]
fn personal_and_space_blocks_are_byte_identical_across_order_and_time() {
    let build_state = |reverse: bool| {
        let mut state = State::default();
        let mut personal = Held::new(PERSONAL, Store::Personal);
        let mut rule_ids: Vec<u64> = (1..=6).collect();
        let mut fact_ids: Vec<u64> = (101..=112).collect();
        if reverse {
            rule_ids.reverse();
            fact_ids.reverse();
        }
        for id in rule_ids {
            personal.rules.push(MemoryRule {
                id,
                text: format!("Rule {id}"),
                sensitive: false,
                learned: person_learned(id),
                was: None,
                moved: None,
                pinned: id == 5,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
                stale: None,
            });
        }
        for id in fact_ids {
            personal.knowledge.push(Knowledge {
                id,
                text: format!("Fact {id}"),
                about: Vec::new(),
                sensitive: false,
                check: None,
                learned: person_learned(id),
                was: None,
                checked: None,
                stale: None,
                moved: None,
                pinned: id == 110,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
            });
        }
        state.held.insert(PERSONAL.to_owned(), personal);

        let mut space = Held::new("space:alpha", Store::Space);
        let mut space_ids: Vec<u64> = (201..=205).collect();
        if reverse {
            space_ids.reverse();
        }
        for id in space_ids {
            space.rules.push(MemoryRule {
                id,
                text: format!("Space rule {id}"),
                sensitive: false,
                learned: person_learned(id),
                was: None,
                moved: None,
                pinned: id == 204,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
                stale: None,
            });
        }
        state.held.insert("space:alpha".to_owned(), space);
        state
            .space_names
            .insert("alpha".to_owned(), "Alpha".to_owned());
        state
    };

    let state_a = build_state(false);
    let state_b = build_state(true);

    let p_t1 = collect_personal(&state_a, Some(1_000), true);
    let p_t2 = collect_personal(&state_b, Some(999_999_999), true);
    assert_eq!(p_t1.lines, p_t2.lines);
    assert_eq!(p_t1.agent_notes, p_t2.agent_notes);

    let s_t1 = collect_space_for_id(&state_a, "alpha", "Alpha", Some(1_000), true).unwrap();
    let s_t2 = collect_space_for_id(&state_b, "alpha", "Alpha", Some(999_999_999), true).unwrap();
    assert_eq!(s_t1.lines, s_t2.lines);
    assert_eq!(s_t1.agent_notes, s_t2.agent_notes);
}

#[tokio::test]
async fn active_thesis_slot_and_non_code_topic_source_jit() {
    use crate::server::memory::sources::{
        ingest_source, pin_signal, IngestSourceRequest, PinSignalRequest, SignalSubtype, TrustClass,
    };
    use crate::server::ServerCore as _;

    let core = Core::new(Default::default(), None).unwrap();
    let project = "/tmp/strategic-org-project";
    {
        let mut state = core.memory().state.locked();
        state.keys.insert(project.to_owned(), project.to_owned());
        let mut own = Held::new(project, Store::Project);
        own.rules
            .push(test_rule(1, "Keep briefs concise.".to_owned(), 1, true));
        state.held.insert(project.to_owned(), own);
        core.memory().save(&mut state, project);
    }

    // 1. When no pinned thesis exists, Active Thesis emits zero tokens.
    let brief_without_thesis = body(
        &core,
        Reader {
            project: project.to_owned(),
            goal: None,
            read: String::new(),
            task: String::new(),
            on_board: vec!["The goal, card #1: Grow enterprise".to_owned()],
            is_chief: false,
        },
    )
    .expect("brief without thesis");
    assert!(
        !brief_without_thesis.contains("Active Thesis:"),
        "Active Thesis must emit zero tokens when none exist: {brief_without_thesis}"
    );

    // 2. Pin an Active Thesis and an unpinned topic signal + ingest an untrusted primary source.
    let (thesis_id, _) = pin_signal(
        &core,
        PinSignalRequest {
            store_key: project.to_owned(),
            org_id: None,
            text: "Frontier enterprise teams buy workflow velocity before headcount reduction."
                .to_owned(),
            subtype: Some(SignalSubtype::Thesis),
            source_refs: vec!["src:interview-1@[00:08:20]".to_owned()],
            topics: vec!["positioning".to_owned(), "enterprise".to_owned()],
            review_after: None,
            pinned: true,
            agent_id: None,
            agent_name: None,
            person_name: Some("Founder".to_owned()),
            caller_space_id: None,
            caller_org_id: None,
        },
    )
    .expect("pin active thesis");

    let (signal_id, _) = pin_signal(
        &core,
        PinSignalRequest {
            store_key: project.to_owned(),
            org_id: None,
            text: "Healthcare procurement requires BAA addendum before pilot signoff.".to_owned(),
            subtype: Some(SignalSubtype::Signal),
            source_refs: vec!["src:call-9@[00:21:10]".to_owned()],
            topics: vec!["procurement".to_owned(), "healthcare".to_owned()],
            review_after: None,
            pinned: false,
            agent_id: None,
            agent_name: None,
            person_name: Some("Founder".to_owned()),
            caller_space_id: None,
            caller_org_id: None,
        },
    )
    .expect("pin topic signal");

    let ingested = ingest_source(
        &core,
        IngestSourceRequest {
            store_key: project.to_owned(),
            org_id: None,
            kind: "transcript".to_owned(),
            title: "Hospital CISO Call".to_owned(),
            trust_class: Some(TrustClass::ExternalUntrusted),
            topics: vec!["procurement".to_owned()],
            raw_text: "[00:21:10] Hospital CISO confirmed procurement stalls without a signed BAA."
                .to_owned(),
            ..Default::default()
        },
    )
    .expect("ingest source");

    let brief_with_thesis = body(
        &core,
        Reader {
            project: project.to_owned(),
            goal: None,
            read: String::new(),
            task: String::new(),
            on_board: vec!["The goal, card #1: Grow enterprise".to_owned()],
            is_chief: false,
        },
    )
    .expect("brief with thesis");
    let (prefix, _) = brief_with_thesis
        .split_once("The goal, card #1:")
        .expect("on_board divider");
    let thesis_section = prefix
        .split("\n\n")
        .find(|s| s.starts_with("Active Thesis:"))
        .expect("Active Thesis inside frozen static prefix");
    assert!(thesis_section.contains(&format!("#{thesis_id} [thesis]")));
    assert!(thesis_section.contains("src:interview-1@[00:08:20]"));
    let thesis_body = thesis_section
        .strip_prefix("Active Thesis:\n")
        .unwrap_or(thesis_section);
    assert!(
        thesis_body.chars().count() <= MAX_ACTIVE_THESIS_CHARS,
        "Active Thesis exceeded cap: {} chars",
        thesis_body.chars().count()
    );
    // Pinned thesis is NOT duplicated under Pinned knowledge.
    assert!(
        !prefix.contains(&format!("Pinned knowledge:\n- #{thesis_id}")),
        "Active Thesis entry must not duplicate in Pinned knowledge: {prefix}"
    );

    // 3. Frozen Turn-1 mirror pointer replaces dynamic topic/source JIT dumps so non-code text
    //    never injects untrusted prose or invalidates KV cache while Active Thesis stays intact.
    assert!(
        prefix.contains("Research mirror (read-only):")
            && prefix.contains("$SIKEMUX_RESEARCH_DIR")
            && prefix.contains("INDEX.md")
            && prefix.contains("topics/ & sources/trusted/")
            && prefix.contains("page(show, derivedFrom)"),
        "expected frozen 2-line static mirror pointer in prefix: {prefix}"
    );
    let _ = (signal_id, ingested.source.source_id);
    let agent_id = "agent-non-code-jit";
    let jit = jit_for_text(
        &core,
        agent_id,
        project,
        "Prepare healthcare procurement checklist for the hospital pilot",
    );
    assert!(
        jit.is_none(),
        "dynamic topic/source JIT dumps must be replaced by static mirror pointer: {jit:?}"
    );
    assert!(
        !core.space().taint().state(agent_id).read_untrusted,
        "non-code text without explicit research(read) must not taint agent via JIT"
    );
}
