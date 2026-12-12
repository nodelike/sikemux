use super::*;

fn write_skill(folder: &Path, name: &str) {
    std::fs::create_dir_all(folder.join(name)).unwrap();
    std::fs::write(
        folder.join(name).join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} skill\n---\n"),
    )
    .unwrap();
}

#[test]
fn the_overview_shows_both_sides_and_the_names_they_share() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let claude = root.path().join("claude-skills");
    let empty = root.path().join("empty-skills");
    std::fs::create_dir_all(&empty).unwrap();
    skills::create(&data, "deploy", "Deploys", "").unwrap();
    skills::create(&data, "review", "Reviews", "").unwrap();
    write_skill(&claude, "deploy");
    write_skill(&claude, "notes");

    let seen = library_overview(&data, vec![("Claude", claude), ("Pi", empty)]);
    assert_eq!(seen.skills.len(), 2);
    assert_eq!(seen.own.len(), 1);
    assert_eq!(seen.own[0].agent, "Claude");
    assert_eq!(seen.own[0].skills.len(), 2);
    assert_eq!(seen.clashes, vec!["deploy".to_string()]);
}

#[cfg(unix)]
#[test]
fn a_linked_skill_is_shared_not_added_or_own() {
    let root = tempfile::tempdir().unwrap();
    let shared = root.path().join("shared");
    let hermes = root.path().join("hermes-skills");
    write_skill(&shared, "linked");
    write_skill(&hermes, "real");
    std::os::unix::fs::symlink(shared.join("linked"), hermes.join("linked")).unwrap();
    let folders = vec![("Hermes", hermes.clone())];
    let added = added_skills(&folders, &mut HashSet::new());
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].name, "real");
    let seen = library_overview(&root.path().join("data"), folders);
    assert_eq!(seen.own[0].skills.len(), 1);
}

#[test]
fn only_skills_that_were_not_there_before_count_as_added() {
    let root = tempfile::tempdir().unwrap();
    let claude = root.path().join("claude-skills");
    write_skill(&claude, "notes");
    let folders = vec![("Claude", claude.clone())];
    let mut known = HashSet::new();
    assert_eq!(added_skills(&folders, &mut known).len(), 1);
    assert!(added_skills(&folders, &mut known).is_empty());

    write_skill(&claude, "deploy");
    std::fs::create_dir_all(claude.join("half-written")).unwrap();
    let added = added_skills(&folders, &mut known);
    assert_eq!(
        added,
        vec![GlobalSkillAdded {
            agent: "Claude".to_owned(),
            name: "deploy".into(),
            path: claude.join("deploy"),
        }]
    );
}

#[test]
fn a_skills_folder_not_made_yet_is_watched_from_the_folder_above() {
    let root = tempfile::tempdir().unwrap();
    let real = sikemux_process::files::real_path(root.path()).unwrap();
    let skills = root.path().join(".claude/skills");
    let ancestor_mode = if cfg!(target_os = "macos") {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    assert_eq!(resolved(&skills), real.join(".claude/skills"));
    assert_eq!(watch_target(&skills), (real.clone(), ancestor_mode));
    std::fs::create_dir_all(&skills).unwrap();
    assert_eq!(
        watch_target(&skills),
        (real.join(".claude/skills"), RecursiveMode::Recursive)
    );
}

#[test]
fn only_changes_inside_or_on_the_way_to_a_skills_folder_count() {
    let folders = [PathBuf::from("/home/me/.claude/skills")];
    assert!(concerns(Path::new("/home/me/.claude"), &folders));
    assert!(concerns(
        Path::new("/home/me/.claude/skills/notes/SKILL.md"),
        &folders
    ));
    assert!(!concerns(
        Path::new("/home/me/projects/app/main.rs"),
        &folders
    ));
    assert!(!concerns(
        Path::new("/home/me/.claude/projects/log.jsonl"),
        &folders
    ));
}

#[tokio::test]
async fn a_skill_written_into_a_folder_made_after_watching_began_is_reported() {
    let root = tempfile::tempdir().unwrap();
    let hub = Arc::new(WatchHub::new());
    let skills = root.path().join(".claude/skills");
    let (told, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let folders = vec![("Claude", skills.clone())];
    let task = tokio::spawn({
        let hub = hub.clone();
        async move {
            watch_folders(&hub, folders, move |added| {
                let _ = told.send(added);
            })
            .await;
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;

    std::fs::create_dir_all(&skills).unwrap();
    let mut found = None;
    for attempt in 0..30 {
        write_skill(&skills, &format!("notes-{attempt}"));
        if let Ok(Some(added)) = tokio::time::timeout(Duration::from_secs(1), heard.recv()).await {
            found = Some(added);
            break;
        }
    }
    task.abort();
    let added = found.expect("a new skill is reported");
    assert!(added.name.starts_with("notes-"), "{}", added.name);
    assert_eq!(added.agent, "Claude");
}

#[test]
fn adopting_moves_a_global_skill_in_and_refuses_anything_else() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let claude = root.path().join("claude-skills");
    write_skill(&claude, "notes");
    let folders = vec![("Claude", claude.clone())];

    assert!(adopt_global(&data, &folders, &root.path().join("elsewhere/notes")).is_err());
    let skill = adopt_global(&data, &folders, &claude.join("notes")).unwrap();
    assert_eq!(skill.name, "notes");
    assert!(!claude.join("notes").exists());
    assert_eq!(skills::list(&data).len(), 1);
}
