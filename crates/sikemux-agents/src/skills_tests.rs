use super::*;

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sikemux-skills-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn names_are_lowercase_words_joined_by_single_hyphens() {
    assert!(check_name("deploy-preview").is_ok());
    assert!(check_name("pdf2").is_ok());
    for bad in [
        "",
        "Deploy",
        "deploy_preview",
        "-deploy",
        "deploy-",
        "a--b",
        "../x",
        &"a".repeat(65),
    ] {
        assert!(check_name(bad).is_err(), "{bad} should be refused");
    }
}

#[test]
fn frontmatter_reads_plain_quoted_and_folded_values() {
    let plain = "---\nname: deploy\ndescription: Ship it\n---\nbody";
    assert_eq!(
        frontmatter(plain),
        (Some("deploy".into()), Some("Ship it".into()))
    );
    let quoted = "---\nname: 'deploy'\ndescription: \"Say \\\"hi\\\"\"\n---\n";
    assert_eq!(
        frontmatter(quoted),
        (Some("deploy".into()), Some("Say \"hi\"".into()))
    );
    let folded =
        "---\nname: deploy\ndescription: >\n  Ships the app\n  to staging\nlicense: MIT\n---\n";
    assert_eq!(
        frontmatter(folded).1.as_deref(),
        Some("Ships the app to staging")
    );
    assert_eq!(frontmatter("# no frontmatter"), (None, None));
}

#[test]
fn a_created_skill_is_listed_and_can_be_removed() {
    let data = scratch();
    let skill = create(
        &data,
        "deploy-preview",
        "Deploys a \"preview\"\nbuild",
        "Run `make preview`.",
    )
    .unwrap();
    assert_eq!(skill.description, "Deploys a \"preview\" build");
    let text = fs::read_to_string(library(&data).join("deploy-preview/SKILL.md")).unwrap();
    assert!(text.starts_with("---\nname: deploy-preview\ndescription: \"Deploys a \\\"preview\\\" build\"\n---\n\nRun `make preview`.\n"));
    assert_eq!(list(&data), vec![skill]);
    assert!(create(&data, "deploy-preview", "again", "").is_err());

    remove(&data, "deploy-preview").unwrap();
    assert!(list(&data).is_empty());
    assert!(remove(&data, "deploy-preview").is_err());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn create_refuses_a_missing_description() {
    let data = scratch();
    assert!(create(&data, "deploy", "  ", "body").is_err());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn install_copies_a_folder_under_its_declared_name_without_git_files() {
    let data = scratch();
    let source = data.join("download/whatever");
    fs::create_dir_all(source.join("scripts")).unwrap();
    fs::create_dir_all(source.join(".git")).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: pdf-tools\ndescription: Reads PDFs\n---\n",
    )
    .unwrap();
    fs::write(source.join("scripts/run.sh"), "echo hi").unwrap();

    let skill = install_folder(&data, &source).unwrap();
    assert_eq!(skill.name, "pdf-tools");
    assert!(library(&data).join("pdf-tools/scripts/run.sh").exists());
    assert!(!library(&data).join("pdf-tools/.git").exists());
    assert!(install_folder(&data, &source).is_err());
    assert!(install_folder(&data, &data.join("download")).is_err());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn install_follows_links_so_a_linked_script_or_folder_arrives_whole() {
    let data = scratch();
    let elsewhere = data.join("elsewhere");
    fs::create_dir_all(elsewhere.join("lib")).unwrap();
    fs::write(elsewhere.join("run.sh"), "echo hi").unwrap();
    fs::write(elsewhere.join("lib/util.sh"), "echo util").unwrap();
    let source = data.join("source/notes");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: notes\ndescription: Notes\n---\n",
    )
    .unwrap();
    crate::os::symlink(&elsewhere.join("run.sh"), &source.join("run.sh")).unwrap();
    crate::os::symlink(&elsewhere.join("lib"), &source.join("lib")).unwrap();

    install_folder(&data, &source).unwrap();
    let copied = library(&data).join("notes");
    assert_eq!(
        fs::read_to_string(copied.join("run.sh")).unwrap(),
        "echo hi"
    );
    assert_eq!(
        fs::read_to_string(copied.join("lib/util.sh")).unwrap(),
        "echo util"
    );
    assert!(!fs::symlink_metadata(copied.join("lib"))
        .unwrap()
        .file_type()
        .is_symlink());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn a_copy_that_fails_leaves_nothing_behind_and_the_name_free() {
    let data = scratch();
    let source = data.join("source/notes");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: notes\ndescription: Notes\n---\n",
    )
    .unwrap();
    crate::os::symlink(&data.join("missing"), &source.join("broken")).unwrap();
    assert!(install_folder(&data, &source).is_err());

    let looping = data.join("source/looping");
    fs::create_dir_all(&looping).unwrap();
    fs::write(
        looping.join("SKILL.md"),
        "---\nname: looping\ndescription: Loops\n---\n",
    )
    .unwrap();
    crate::os::symlink(&looping, &looping.join("again")).unwrap();
    assert!(install_folder(&data, &looping)
        .unwrap_err()
        .contains("links back into itself"));

    assert_eq!(fs::read_dir(library(&data)).unwrap().count(), 0);
    fs::remove_file(source.join("broken")).unwrap();
    assert_eq!(install_folder(&data, &source).unwrap().name, "notes");
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn remove_clears_a_folder_even_without_its_skill_file() {
    let data = scratch();
    fs::create_dir_all(library(&data).join("broken")).unwrap();
    remove(&data, "broken").unwrap();
    assert!(!library(&data).join("broken").exists());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn a_clone_that_cannot_connect_fails_rather_than_waiting() {
    let data = scratch();
    let started = std::time::Instant::now();
    assert!(install_git(&data, "https://127.0.0.1:9/skill.git", None).is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn install_git_refuses_local_paths_and_escaping_subfolders() {
    let data = scratch();
    assert!(install_git(&data, "/tmp/repo", None).is_err());
    assert!(install_git(&data, "https://example.com/repo.git", Some("../x")).is_err());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn the_claude_plugin_names_itself_sikemux_and_links_the_library() {
    let data = scratch();
    let plugin = claude_plugin(&data).unwrap();
    let manifest = fs::read_to_string(plugin.join(".claude-plugin/plugin.json")).unwrap();
    assert!(manifest.contains("\"name\": \"sikemux\""));
    create(&data, "deploy", "Deploys", "").unwrap();
    assert!(plugin.join("skills/deploy/SKILL.md").exists());
    assert_eq!(claude_plugin(&data).unwrap(), plugin);
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn editable_defaults_refresh_when_unmodified_and_preserve_user_edits() {
    let data = scratch();
    let lib = ready_library(&data).unwrap();
    let skill_dir = lib.join(WORKFLOWS_SKILL);
    let skill_file = skill_dir.join(SKILL_FILE);
    let stamp_file = skill_dir.join(SEEDED_HASH_FILE);

    let v1 = "---\nname: sikemux-workflows\ndescription: v1\n---\n\nOld copy.\n";
    let v2 = "---\nname: sikemux-workflows\ndescription: v2\n---\n\nNew copy.\n";

    // Initial seed writes file + stamp.
    place_default_editable(&lib, WORKFLOWS_SKILL, v1).unwrap();
    assert_eq!(fs::read_to_string(&skill_file).unwrap(), v1);
    assert_eq!(
        fs::read_to_string(&stamp_file).unwrap().trim(),
        skill_sha256(v1)
    );

    // Unmodified copy refreshes on upgrade.
    place_default_editable(&lib, WORKFLOWS_SKILL, v2).unwrap();
    assert_eq!(fs::read_to_string(&skill_file).unwrap(), v2);
    assert_eq!(
        fs::read_to_string(&stamp_file).unwrap().trim(),
        skill_sha256(v2)
    );

    // User edit is preserved across upgrades.
    let customized = "---\nname: sikemux-workflows\ndescription: custom\n---\n\nMy rules.\n";
    fs::write(&skill_file, customized).unwrap();
    place_default_editable(&lib, WORKFLOWS_SKILL, v1).unwrap();
    assert_eq!(fs::read_to_string(&skill_file).unwrap(), customized);
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn antigravity_workspace_links_the_sikemux_skills_library() {
    let data = scratch();
    place_built_in(&data).unwrap();
    let workspace = antigravity_workspace(&data).unwrap();
    assert!(workspace
        .join(".agents/skills/sikemux-workflows/SKILL.md")
        .exists());
    assert_eq!(antigravity_workspace(&data).unwrap(), workspace);
    fs::remove_dir_all(data).unwrap();
}
