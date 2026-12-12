use super::*;
use crate::server::edits::tests_git::git_in;

/// On 2026-11-23 a person whose commits must not credit an agent still got "Agent:" lines:
/// the commits the land queue makes by itself put the footer on whatever the setting said.
#[test]
fn a_commit_the_core_makes_names_no_agent_where_attribution_is_off() {
    let root = tempfile::tempdir().unwrap();
    let dir = sikemux_process::files::real_path(root.path()).unwrap();
    git_in(&dir, &["init", "-q", "-b", "main"]);
    let agent = Agent {
        name: "Otter".to_owned(),
        cli: "claude".to_owned(),
        cli_version: None,
        model: None,
        sikemux: None,
        session: None,
        chat: "chat".to_owned(),
    };
    let parents = vec!["0".repeat(40)];
    let made_of = Commit {
        tree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        parents: &parents,
    };
    let key = iroh::SecretKey::generate();
    let footer = || of_core_commit(&dir, std::slice::from_ref(&agent), &made_of, Some(&key));
    git_in(&dir, &["config", "sikemux.attribution", "true"]);
    assert!(footer().iter().any(|line| line.starts_with("Agent: Otter")));

    git_in(&dir, &["config", "sikemux.attribution", "false"]);
    assert_eq!(footer(), Vec::<String>::new());
}

/// With attribution off, an agent's own `git commit` got no footer and no notes, so who
/// wrote which of its lines was lost.
#[test]
fn a_commit_naming_no_agent_keeps_who_made_it_and_whose_lines_it_holds() {
    let root = tempfile::tempdir().unwrap();
    let dir = sikemux_process::files::real_path(root.path()).unwrap();
    git_in(&dir, &["init", "-q", "-b", "main"]);
    git_in(&dir, &["config", "user.name", "t"]);
    git_in(&dir, &["config", "user.email", "t@t"]);
    git_in(&dir, &["config", "sikemux.attribution", "false"]);
    std::fs::write(dir.join("both.txt"), "otter\nheron\n").unwrap();
    git_in(&dir, &["add", "both.txt"]);
    git_in(&dir, &["commit", "-qm", "both"]);
    let sha = git_in(&dir, &["rev-parse", "HEAD"]);
    let (tree, parents, _) = read_commit(&dir, &sha).unwrap();
    let agent = |name: &str| Agent {
        name: name.to_owned(),
        cli: "claude".to_owned(),
        cli_version: None,
        model: None,
        sikemux: None,
        session: Some(format!("{name}-session")),
        chat: format!("{name}-chat"),
    };
    let agents = [agent("Otter"), agent("Heron")];
    let lines = r#"{"Heron-session":{"both.txt":[[2,2]]},"Otter-session":{"both.txt":[[1,1]]}}"#;
    let key = iroh::SecretKey::generate();
    let made_of = Commit {
        tree: &tree,
        parents: &parents,
    };
    let note = trailers::signed_note(lines, &made_of, &key);
    let pending = unattributed(
        &agents,
        Some(note),
        tree.clone(),
        parents.clone(),
        Some(&key),
    )
    .expect("notes to put on the commit");
    let put = |notes: &str, text: &str| {
        let notes = format!("--ref={notes}");
        run(
            &dir,
            &["notes", &notes, "add", "-f", "-F", "-", &sha],
            None,
            Some(text.as_bytes()),
        )
        .unwrap();
    };
    put(trailers::NOTES_REF, pending.note.as_deref().unwrap());
    put(
        trailers::COMMITTERS_REF,
        pending.committer.as_deref().unwrap(),
    );

    let hosts = [key.public()];
    let read = |notes: &str| {
        let blob = git(&dir, &["notes", &format!("--ref={notes}"), "show", &sha]).unwrap();
        trailers::verify_note(&blob, &made_of, &hosts)
            .unwrap()
            .to_owned()
    };
    let named = serde_json::from_str::<Committer>(&read(trailers::COMMITTERS_REF)).unwrap();
    let keys: Vec<String> = (named.agents().iter())
        .map(|agent| agent.key().to_owned())
        .collect();
    assert_eq!(keys, ["Otter-session", "Heron-session"]);
    let wrote = note::read(&dir, &[sha.as_str()], &hosts);
    let wrote = &wrote[&sha];
    assert!(keys.iter().all(|key| wrote.contains_key(key)));
}

#[test]
fn credits_claude_matches_trailing_footers_only_and_ignores_code_fences_and_discussions() {
    assert!(credits_claude(
        "Fix bug\n\nCo-Authored-By: Claude <noreply@anthropic.com>"
    ));
    assert!(credits_claude(
        "Fix bug\n\nCo-Authored-By: Claude Opus <noreply@anthropic.com>\nSigned-off-by: Alice <a@b.com>"
    ));
    assert!(credits_claude(
        "## Summary\n- Done\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n"
    ));
    assert_eq!(
        without_claude_credit("Fix bug\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n"),
        "Fix bug"
    );

    let quoted_fence = "Repro:\n```\nCo-Authored-By: Claude <noreply@anthropic.com>\n🤖 Generated with Claude Code\n```\n";
    assert!(!credits_claude(quoted_fence));
    assert_eq!(without_claude_credit(quoted_fence), quoted_fence.trim_end());

    let discussion = "Bug report: \"Generated with Claude Code\" caused false positives.\n\nWe fixed it in footer.rs.";
    assert!(!credits_claude(discussion));

    let title = "Fix credits_claude false positive on \"Generated with Claude Code\"";
    assert!(!credits_claude(title));

    let blockquote = "Summary:\n> Co-Authored-By: Claude <noreply@anthropic.com>";
    assert!(!credits_claude(blockquote));
}

#[test]
fn sikemux_trailers_config_turns_off_trailers_and_overrides_attribution() {
    let root = tempfile::tempdir().unwrap();
    let dir = sikemux_process::files::real_path(root.path()).unwrap();
    git_in(&dir, &["init", "-q", "-b", "main"]);
    assert!(attributed(&dir));

    git_in(&dir, &["config", "--bool", "sikemux.trailers", "false"]);
    assert!(!attributed(&dir));

    git_in(&dir, &["config", "--bool", "sikemux.attribution", "false"]);
    git_in(&dir, &["config", "--bool", "sikemux.trailers", "true"]);
    assert!(attributed(&dir));
}
