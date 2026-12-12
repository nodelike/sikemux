use super::*;
use sikemux_view::memory::{Learned, Stale};

fn rule(id: u64, text: &str, agent: Option<&str>, pinned: bool) -> MemoryRule {
    MemoryRule {
        id,
        text: text.to_owned(),
        sensitive: false,
        learned: Learned {
            agent: agent.map(str::to_owned),
            name: agent.map(|_| "Chief".to_owned()),
            feed: None,
            turn: None,
            at: 1,
            with: None,
            person: None,
        },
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

const GROK_RULE: &str = "Use a new Grok chat (Expert or Auto, signed in, own tab in the Sikemux browser) for questions that need many live sources. Fetch a known doc page directly. Use the Grok bot only when Grok chat's limit has run out.";
const GIORNO_WORK: &str = "run a quick read-only audit on track 1 (idb, fluidaudio, dead files/examples, and safe test cuts) and give you the exact zero-risk list before we touch a single file?";

#[test]
fn giorno_read_only_audit_does_not_match_grok_rule_even_when_binding() {
    let agent_note = rule(1, GROK_RULE, Some("agent-chief"), false);
    assert_eq!(
        best_matching_rule(std::iter::once((0, &agent_note)), GIORNO_WORK),
        None
    );

    let person_rule = rule(1, GROK_RULE, None, false);
    assert_eq!(
        best_matching_rule(std::iter::once((0, &person_rule)), GIORNO_WORK),
        None
    );

    let pinned_rule = rule(1, GROK_RULE, Some("agent-chief"), true);
    assert_eq!(
        best_matching_rule(std::iter::once((0, &pinned_rule)), GIORNO_WORK),
        None
    );
}

#[test]
fn generic_verbs_and_unrelated_targets_do_not_false_positive() {
    let rules = [
        rule(
            2,
            "Show design mockups and let the user choose before implementing any UI redesign.",
            None,
            false,
        ),
        rule(
            6,
            "Do not restart Sikemux, since it stops running agents and interrupts the user's work.",
            None,
            false,
        ),
        rule(
            77,
            "Never use em dashes in blog posts, docs, site copy, or user-facing writing. Use commas, periods, parentheses, or colons instead.",
            None,
            false,
        ),
        rule(
            78,
            "Keep related work aligned to shared research: whenever a research artifact or architectural decision lands, update Shared Space with its artifact ID and cross-track touchpoints. Before briefing any new design or engineering worker, check Shared Space research and memory_list.",
            Some("agent-chief"),
            true,
        ),
        rule(
            83,
            "If you find any issue with Sikemux, raise it directly to Sikemux's chief via agent_send.",
            None,
            false,
        ),
    ];
    let match_work = |work: &str| best_matching_rule(rules.iter().map(|r| (0, r)), work);

    assert_eq!(match_work("show you the diff?"), None);
    assert_eq!(match_work("check the code and update the test?"), None);
    assert_eq!(match_work("update cargo.toml?"), None);
    assert_eq!(match_work("find where this function is called?"), None);
    assert_eq!(match_work("restart the postgres container?"), None);
    assert_eq!(match_work("write the blog post?"), None);
    assert_eq!(match_work(GIORNO_WORK), None);
}

#[test]
fn inactive_sensitive_and_unpinned_agent_notes_never_match() {
    let mut superseded = rule(
        1,
        "Commit all dirty work before ending a turn.",
        None,
        false,
    );
    superseded.superseded_by = Some(2);

    let mut stale = rule(
        2,
        "Commit all dirty work before ending a turn.",
        Some("agent-a"),
        true,
    );
    stale.stale = Some(Stale::Failed {
        since: 1,
        why: "outdated".into(),
    });

    let mut sensitive = rule(
        3,
        "Commit all dirty work before ending a turn.",
        None,
        false,
    );
    sensitive.sensitive = true;

    let unpinned_note = rule(
        4,
        "Commit all dirty work before ending a turn.",
        Some("agent-a"),
        false,
    );

    let rules = [superseded, stale, sensitive, unpinned_note];
    assert_eq!(
        best_matching_rule(rules.iter().map(|r| (0, r)), "commit this?"),
        None
    );
}

#[test]
fn genuine_binding_rules_still_match_offers() {
    let rules = [
        rule(
            2,
            "Show design mockups and let the user choose before implementing any UI redesign.",
            None,
            false,
        ),
        rule(
            4,
            "Commit all dirty or pending work, then push local commits and fix any pre-push hook failures.",
            None,
            false,
        ),
        rule(
            6,
            "Do not restart Sikemux, since it stops running agents and interrupts the user's work.",
            None,
            false,
        ),
        rule(
            14,
            "Confirm with the user before posting, replying or publishing anything externally.",
            None,
            false,
        ),
        rule(20, "Never push without asking.", None, false),
        rule(
            21,
            "Always run cargo clippy before landing.",
            None,
            false,
        ),
    ];
    let match_work = |work: &str| best_matching_rule(rules.iter().map(|r| (0, r)), work);

    assert_eq!(
        match_work("commit this?").as_deref(),
        Some(rules[1].text.as_str())
    );
    assert_eq!(
        match_work("commit the changes?").as_deref(),
        Some(rules[1].text.as_str())
    );
    assert_eq!(
        match_work("commit and push?").as_deref(),
        Some(rules[1].text.as_str())
    );
    assert_eq!(
        match_work("push these commits?").as_deref(),
        Some(rules[1].text.as_str())
    );
    assert_eq!(
        match_work("restart sikemux?").as_deref(),
        Some(rules[2].text.as_str())
    );
    assert_eq!(
        match_work("publish this blog post?").as_deref(),
        Some(rules[3].text.as_str())
    );
    assert_eq!(
        match_work("implement the ui redesign?").as_deref(),
        Some(rules[0].text.as_str())
    );
    assert_eq!(
        match_work("run cargo clippy?").as_deref(),
        Some(rules[5].text.as_str())
    );
    assert_eq!(
        best_matching_rule(std::iter::once((0, &rules[4])), "push these commits?").as_deref(),
        Some(rules[4].text.as_str())
    );
}
