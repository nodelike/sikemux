use super::*;

#[test]
fn skips_what_cannot_be_used_and_keeps_the_rest() {
    let parsed = parse(
        r##"{ "agents": [
                { "type": "dima", "command": "/bin/dima", "env": { "A": "b" } },
                { "type": "claude", "command": "claude" },
                { "type": "Bad", "command": "x" },
                { "type": "nocmd", "command": " " },
                { "type": "dima", "command": "/bin/other" },
                { "type": "colour", "command": "x", "brand": "red" },
                { "type": "full", "command": "x", "label": "Full", "brand": "#ABCDEF",
                  "args": ["serve"], "modes": { "normal": "n", "bypass": "b" } }
            ] }"##,
        "test",
    );
    let kinds: Vec<_> = parsed.entries.iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, ["dima", "full"]);
    let dima = &parsed.entries[0];
    assert_eq!(dima.label, "dima");
    assert_eq!(dima.brand, "#8b949e");
    assert_eq!(dima.probe, ["--version"]);
    assert!(matches!(
        &dima.chat,
        Some(ChatDriver::Acp {
            args: ["acp"],
            modes: None,
            compact: "compact",
            asks_before_tools: false
        })
    ));
    assert_eq!(parsed.env["dima"]["A"], "b");
    assert_eq!(parsed.entries[1].brand, "#abcdef");
}

/// Holds the environment variable that names the file while a test uses it.
static ENV: Mutex<()> = Mutex::new(());

struct EnvGuard {
    previous: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(path: &Path) -> Self {
        let previous = std::env::var_os(CUSTOM_AGENTS_PATH);
        std::env::set_var(CUSTOM_AGENTS_PATH, path);
        *LOADED.locked() = None;
        crate::launch::discovery::forget_custom();
        Self { previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(previous) => std::env::set_var(CUSTOM_AGENTS_PATH, previous),
            None => std::env::remove_var(CUSTOM_AGENTS_PATH),
        }
        *LOADED.locked() = None;
        crate::launch::discovery::forget_custom();
    }
}

fn config(kind: &str, command: &str) -> CustomAgentConfig {
    CustomAgentConfig {
        r#type: kind.to_owned(),
        command: command.to_owned(),
        ..CustomAgentConfig::default()
    }
}

#[test]
fn added_agents_are_listed_found_and_removed_at_once() {
    let _env = ENV.locked();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("sub").join(FILE_NAME);
    let _guard = EnvGuard::set(&file);

    assert!(list().is_empty());
    assert!(!is_custom("dima"));
    let mut dima = config(" dima ", " /bin/dima ");
    dima.label = Some("Dima".to_owned());
    dima.brand = Some("#ABCDEF".to_owned());
    dima.env = Some(BTreeMap::from([("KEY".to_owned(), "value".to_owned())]));
    let kept = add(dima).unwrap();
    assert_eq!(kept.r#type, "dima");
    assert_eq!(kept.command, "/bin/dima");
    assert_eq!(kept.brand.as_deref(), Some("#abcdef"));

    assert!(is_custom("dima"));
    assert_eq!(list(), [kept]);
    let found = agent("dima").unwrap();
    assert_eq!((found.label, found.command), ("Dima", "/bin/dima"));
    assert_eq!(env_for("dima")["KEY"], "value");
    assert!(crate::agent_catalog::agent("dima").is_some());

    // The file is the camelCase list the loader reads, and nothing is left beside it.
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"type\": \"dima\""), "{text}");
    let leftovers = fs::read_dir(file.parent().unwrap()).unwrap().count();
    assert_eq!(leftovers, 1);

    let again = add(config("dima", "/bin/other")).unwrap_err();
    assert!(again.contains("listed twice"), "{again}");
    let built_in = add(config("claude", "claude")).unwrap_err();
    assert!(built_in.contains("built-in"), "{built_in}");
    assert!(add(config("Bad Id", "x")).is_err());
    assert!(add(config("nocmd", "  ")).is_err());
    let mut colour = config("colour", "x");
    colour.brand = Some("red".to_owned());
    assert!(add(colour).is_err());
    let mut variable = config("variable", "x");
    variable.env = Some(BTreeMap::from([("A=B".to_owned(), "c".to_owned())]));
    assert!(add(variable).is_err());
    let mut blank_modes = config("blank-modes", "x");
    blank_modes.modes = Some(CustomAgentModes {
        normal: " ".to_owned(),
        bypass: "yolo".to_owned(),
    });
    assert!(add(blank_modes).is_err());
    assert_eq!(list().len(), 1);

    add(config("other", "other")).unwrap();
    assert_eq!(list().len(), 2);
    let refused = remove("claude").unwrap_err();
    assert!(refused.contains("built-in"), "{refused}");
    assert_eq!(remove("dima"), Ok(true));
    assert_eq!(remove("dima"), Ok(false));
    assert!(agent("dima").is_none());
    assert!(!is_custom("dima"));
    assert!(is_custom("other"));
    assert_eq!(remove("other"), Ok(true));
    assert!(entries().is_empty());
}

#[test]
fn a_file_that_is_not_a_list_is_never_written_over() {
    let _env = ENV.locked();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join(FILE_NAME);
    let _guard = EnvGuard::set(&file);
    fs::write(&file, "not json").unwrap();
    assert!(add(config("dima", "dima")).is_err());
    assert!(remove("dima").is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "not json");

    // An entry that cannot be used stays when another is added, and is replaced by its id.
    fs::write(
        &file,
        r#"{ "agents": [ { "type": "broken", "command": " " } ], "extra": 1 }"#,
    )
    .unwrap();
    add(config("broken", "fixed")).unwrap();
    add(config("fine", "fine")).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"extra\": 1"), "{text}");
    let kinds: Vec<_> = list().into_iter().map(|agent| agent.r#type).collect();
    assert_eq!(kinds, ["broken", "fine"]);
}
