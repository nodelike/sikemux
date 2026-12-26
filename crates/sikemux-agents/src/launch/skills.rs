//! Points each agent Sikemux launches at the Sikemux skills library, always by
//! adding to the agent's own skills and never by writing into its folders.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sikemux_process::user_environment::shell_var;

use crate::agent_catalog::AgentKind;
use crate::skills::{library, ready_library, LIBRARY_ENV};

/// Environment variable pointing an agent at its primary read-only disposable research mirror.
pub const RESEARCH_DIR_ENV: &str = "SIKEMUX_RESEARCH_DIR";

/// CLI arguments that expose read-only research mirror directories to providers that support
/// `--add-dir` (Claude Code and Antigravity).
pub fn research_mirror_args(provider: &str, dirs: &[PathBuf]) -> Vec<String> {
    if !matches!(
        AgentKind::from_name(provider),
        Some(AgentKind::Claude | AgentKind::Antigravity)
    ) {
        return Vec::new();
    }
    let mut args = Vec::with_capacity(dirs.len() * 2);
    for dir in dirs {
        args.push("--add-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args
}

/// Wires permitted read-only research mirror directories into an agent launch's environment
/// (`SIKEMUX_RESEARCH_DIR`) and provider CLI flags (`--add-dir` for Claude and Antigravity).
pub fn apply_research_mirrors(
    provider: &str,
    dirs: &[PathBuf],
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
) {
    let Some(primary) = dirs.first() else {
        return;
    };
    env.insert(
        RESEARCH_DIR_ENV.into(),
        primary.to_string_lossy().into_owned(),
    );
    if !matches!(
        AgentKind::from_name(provider),
        Some(AgentKind::Claude | AgentKind::Antigravity)
    ) {
        return;
    }
    for dir in dirs {
        let dir_str = dir.to_string_lossy().into_owned();
        let already_added = args.windows(2).any(|pair| {
            pair.first().map(String::as_str) == Some("--add-dir")
                && pair.get(1).map(String::as_str) == Some(dir_str.as_str())
        });
        if !already_added {
            args.push("--add-dir".into());
            args.push(dir_str);
        }
    }
}

/// `data_dir` with the skills library ready in it. Without one, agents launch
/// without Sikemux skills rather than pointed at a missing folder.
pub fn ready(data_dir: &Path) -> Option<&Path> {
    match ready_library(data_dir) {
        Ok(_) => Some(data_dir),
        Err(error) => {
            eprintln!("Sikemux skills are unavailable: {error}");
            None
        }
    }
}

/// Gives a chat agent the library in `data_dir`. Agents that take it in a private
/// home of their own get it from their launcher.
pub(super) fn chat(
    data_dir: &Path,
    provider: &str,
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
) {
    let library = library(data_dir);
    env.insert(LIBRARY_ENV.into(), library.to_string_lossy().into_owned());
    if let Some(kind) = AgentKind::from_name(provider) {
        kind.ops().chat_skills(data_dir, &library, args, env);
    }
}

/// An OpenCode chat's inline config, as `env` or the person's shell sets it, with the
/// skills `library` added.
pub(crate) fn add_to_opencode_chat(library: &Path, env: &mut BTreeMap<String, String>) {
    let existing = env
        .get("OPENCODE_CONFIG_CONTENT")
        .cloned()
        .or_else(inherited_opencode_config);
    if let Some(config) = chat_opencode_config(existing.as_deref(), &opencode_user_paths(), library)
    {
        env.insert("OPENCODE_CONFIG_CONTENT".into(), config);
    }
}

/// An agent's skill arguments, or none when they cannot be made.
pub fn skill_args(
    data_dir: Option<&Path>,
    make: impl FnOnce(&Path) -> std::io::Result<Vec<String>>,
) -> Vec<String> {
    let Some(data_dir) = data_dir else {
        return Vec::new();
    };
    make(data_dir).unwrap_or_else(|error| {
        eprintln!("Sikemux skills are unavailable to this agent: {error}");
        Vec::new()
    })
}

pub fn opencode_user_paths() -> Vec<String> {
    let config_home = shell_var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            sikemux_process::paths::home()
                .unwrap_or_default()
                .join(".config")
        });
    opencode_own_paths(&config_home.join("opencode"))
}

pub fn inherited_opencode_config() -> Option<String> {
    shell_var("OPENCODE_CONFIG_CONTENT")
}

/// An OpenCode chat's inline config with the skills library added and its todo list on. A
/// config that is not plain JSON is left as the person wrote it, without either.
fn chat_opencode_config(
    existing: Option<&str>,
    own_paths: &[String],
    library: &Path,
) -> Option<String> {
    let mut config = match existing.map(str::trim).filter(|text| !text.is_empty()) {
        None => json!({}),
        Some(text) => serde_json::from_str::<Value>(text)
            .ok()
            .filter(Value::is_object)?,
    };
    add_opencode_paths(&mut config, own_paths, library);
    if let Some(config) = config.as_object_mut() {
        match config
            .get_mut("experimental")
            .and_then(Value::as_object_mut)
        {
            Some(experimental) => {
                experimental.insert("todo".to_owned(), json!(true));
            }
            None => {
                config.insert("experimental".to_owned(), json!({ "todo": true }));
            }
        }
    }
    Some(config.to_string())
}

/// `--plugin-dir` loads the library as a plugin for this session only. One `=`
/// token, because the flag takes a list and would swallow the next plain word.
pub fn claude_args(data_dir: &Path) -> std::io::Result<Vec<String>> {
    let plugin = crate::skills::claude_plugin(data_dir)?;
    Ok(vec![format!("--plugin-dir={}", plugin.to_string_lossy())])
}

/// `--add-dir` points Antigravity ACP at a workspace root holding `.agents/skills`
/// linked to the Sikemux skills library without touching `~/.gemini`.
pub fn antigravity_args(data_dir: &Path) -> std::io::Result<Vec<String>> {
    let workspace = crate::skills::antigravity_workspace(data_dir)?;
    Ok(vec![
        "--add-dir".into(),
        workspace.to_string_lossy().into_owned(),
    ])
}

pub fn pi_args(data_dir: &Path) -> Vec<String> {
    vec![
        "--skill".into(),
        library(data_dir).to_string_lossy().into_owned(),
    ]
}

/// OMP adds the directories a `--config` file lists to its own.
pub fn omp_args(data_dir: &Path) -> std::io::Result<Vec<String>> {
    let library = library(data_dir);
    std::fs::create_dir_all(&library)?;
    let path = data_dir.join("omp-skills.yml");
    let quoted = serde_json::to_string(&library.to_string_lossy()).unwrap_or_default();
    std::fs::write(
        &path,
        format!("skills:\n  customDirectories:\n    - {quoted}\n"),
    )?;
    Ok(vec!["--config".into(), path.to_string_lossy().into_owned()])
}

/// OpenCode replaces a list set in `OPENCODE_CONFIG_CONTENT` rather than
/// joining it, so the paths from the user's own config ride along.
pub fn add_opencode_paths(config: &mut Value, own_paths: &[String], library: &Path) {
    let Some(root) = config.as_object_mut() else {
        return;
    };
    let skills = root.entry("skills").or_insert_with(|| json!({}));
    let Some(skills) = skills.as_object_mut() else {
        return;
    };
    let mut paths: Vec<String> = skills
        .get("paths")
        .and_then(Value::as_array)
        .map(|paths| {
            paths
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let library = library.to_string_lossy().into_owned();
    for path in own_paths.iter().chain(std::iter::once(&library)) {
        if !paths.contains(path) {
            paths.push(path.clone());
        }
    }
    skills.insert("paths".into(), json!(paths));
}

/// The `skills.paths` in the user's global OpenCode config.
pub fn opencode_own_paths(config_dir: &Path) -> Vec<String> {
    ["opencode.json", "opencode.jsonc"]
        .iter()
        .filter_map(|name| std::fs::read_to_string(config_dir.join(name)).ok())
        .filter_map(|text| serde_json::from_str::<Value>(&plain_json(&text)).ok())
        .flat_map(|config| {
            config
                .pointer("/skills/paths")
                .and_then(Value::as_array)
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect()
}

/// JSON with comments and trailing commas, as OpenCode allows, made plain.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(char) = chars.next() {
        if in_string {
            out.push(char);
            match char {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (char, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(char);
            }
            ('/', Some('/')) => {
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for skipped in chars.by_ref() {
                    if last == '*' && skipped == '/' {
                        break;
                    }
                    last = skipped;
                }
            }
            (',', _) => {
                let rest: String = chars.clone().collect();
                if !matches!(rest.trim_start().chars().next(), Some('}' | ']')) {
                    out.push(char);
                }
            }
            _ => out.push(char),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBRARY: &str = "/Users/me/Library/Application Support/sikemux/skills";

    #[test]
    fn opencode_keeps_the_users_paths_and_adds_the_library_once() {
        let mut config = json!({ "mcp": {}, "skills": { "paths": ["/inherited"] } });
        add_opencode_paths(
            &mut config,
            &["/own".into(), "/inherited".into()],
            Path::new(LIBRARY),
        );
        add_opencode_paths(&mut config, &[], Path::new(LIBRARY));
        assert_eq!(
            config["skills"]["paths"],
            json!(["/inherited", "/own", LIBRARY])
        );
        assert_eq!(config["mcp"], json!({}));
    }

    #[test]
    fn opencode_jsonc_keeps_its_paths_through_comments_and_trailing_commas() {
        let dir = std::env::temp_dir().join(format!("sikemux-opencode-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("opencode.jsonc"),
            "{\n  // my skills\n  \"skills\": { /* team */ \"paths\": [\"~/team//skills\", \"/a,b\",], },\n}\n",
        )
        .unwrap();
        assert_eq!(
            opencode_own_paths(&dir),
            vec!["~/team//skills".to_string(), "/a,b".to_string()]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn omp_gets_a_config_listing_the_library() {
        let data = std::env::temp_dir().join(format!("sikemux-omp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&data).unwrap();
        let args = omp_args(&data).unwrap();
        assert_eq!(args[0], "--config");
        let text = std::fs::read_to_string(&args[1]).unwrap();
        assert!(text.contains("customDirectories:"));
        let quoted = serde_json::to_string(&library(&data).to_string_lossy()).unwrap();
        assert!(text.contains(&quoted), "{text}");
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn claude_gets_the_plugin_as_one_token() {
        let data = std::env::temp_dir().join(format!("sikemux-claude-{}", uuid::Uuid::new_v4()));
        let args = claude_args(&data).unwrap();
        assert_eq!(args.len(), 1);
        assert!(args[0].starts_with("--plugin-dir=") && args[0].ends_with("skills-plugin"));
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn antigravity_chat_skills_adds_workspace_dir_and_library_env() {
        let data =
            std::env::temp_dir().join(format!("sikemux-antigravity-{}", uuid::Uuid::new_v4()));
        crate::skills::place_built_in(&data).unwrap();
        let mut args = vec!["acp".to_owned()];
        let mut env = BTreeMap::new();
        chat(&data, "antigravity", &mut args, &mut env);
        assert_eq!(args.len(), 3);
        assert_eq!(args[0], "acp");
        assert_eq!(args[1], "--add-dir");
        assert!(args[2].ends_with("antigravity-skills"), "{args:?}");
        assert!(Path::new(&args[2])
            .join(".agents/skills/sikemux-workflows/SKILL.md")
            .exists());
        assert_eq!(
            env.get(LIBRARY_ENV).map(String::as_str),
            Some(library(&data).to_string_lossy().as_ref())
        );
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn an_opencode_chat_keeps_an_inline_config_it_cannot_read_untouched() {
        let library = Path::new("/data/skills");
        let added = chat_opencode_config(Some(r#"{"provider":{"x":{}}}"#), &[], library).unwrap();
        assert!(added.contains("/data/skills") && added.contains("provider"));
        assert!(chat_opencode_config(None, &[], library)
            .unwrap()
            .contains("/data/skills"));
        assert_eq!(
            chat_opencode_config(Some("{ // mine\n \"provider\": {}, }"), &[], library),
            None
        );
    }
}
