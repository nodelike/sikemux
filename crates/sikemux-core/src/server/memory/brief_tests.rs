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
