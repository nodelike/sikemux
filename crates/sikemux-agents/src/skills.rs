//! Skills that exist only inside Sikemux: folders holding a `SKILL.md`, kept in
//! the app data folder and handed to every agent Sikemux launches. Nothing here
//! writes into an agent's own folders such as `~/.claude/skills`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

const LIBRARY: &str = "skills";
/// Names the library in a chat's launch, for the chat drivers that must ask the agent to load it.
pub const LIBRARY_ENV: &str = sikemux_process::vars::SKILLS_DIR;
const CLAUDE_PLUGIN: &str = "skills-plugin";
const ANTIGRAVITY_SKILLS: &str = "antigravity-skills";
const SKILL_FILE: &str = "SKILL.md";
const SEEDED_HASH_FILE: &str = ".seeded-sha256";
const NAME_MAX: usize = 64;
const DESCRIPTION_MAX: usize = 1024;
const BODY_MAX: usize = 200_000;
const CLONE_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// `<appData>/skills`, where every Sikemux skill lives in a folder of its own.
pub fn library(data_dir: &Path) -> PathBuf {
    data_dir.join(LIBRARY)
}

pub const CHIEF_SKILL: &str = "sikemux-chief";
pub const WORKFLOWS_SKILL: &str = "sikemux-workflows";

/// The skills Sikemux ships, by name, which it puts in the library as they are.
const BUILT_IN: &[(&str, &str)] = &[(
    "project-setup",
    include_str!("../skills/project-setup/SKILL.md"),
)];

/// Editable default skills seeded into the library once if missing, refreshed on upgrade only
/// when unmodified from the bundled copy so user edits are never clobbered.
const DEFAULT_EDITABLE: &[(&str, &str)] = &[
    (
        CHIEF_SKILL,
        include_str!("../skills/sikemux-chief/SKILL.md"),
    ),
    (
        WORKFLOWS_SKILL,
        include_str!("../skills/sikemux-workflows/SKILL.md"),
    ),
];

const LEGACY_SEEDED_SHA256: &[(&str, &[&str])] = &[
    (
        WORKFLOWS_SKILL,
        &[
            "90fa3b96c69deb1a2f422aa8ddf84dc8649480836efb0b443951afe3cf46185d",
            "48ebd811bce2cdaf380935fb2ea6c6e973ff4ee1c255fa0c9f4bc5ce40e07de5",
            "6c6e5956fe7716eb0af2800c8436be5cb255e0fd65700c4b73288c813db9dc3d",
            "09da1703624eae4139a0cb6ee8c302498355aa2f2318232adaba37b15fe2ba19",
        ],
    ),
    (
        CHIEF_SKILL,
        &[
            "644935821d34997122048947554779273399357c4f215ab470350498a78dcc8b",
            "fc49b915fe8fa202db6b60476e26c092bbc534d28ce9506d8405a8d829f47827",
            "b396ee5719599326b106cf7a4dc71cce901972863b1a4bd5a514e3eeef081f1c",
        ],
    ),
];

fn skill_sha256(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    hex::encode(Sha256::digest(normalized.as_bytes()))
}

fn is_legacy_seeded(name: &str, digest: &str) -> bool {
    LEGACY_SEEDED_SHA256
        .iter()
        .find(|(skill, _)| *skill == name)
        .is_some_and(|(_, hashes)| hashes.contains(&digest))
}

fn place_default_editable(library: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let dir = library.join(name);
    let file = dir.join(SKILL_FILE);
    let stamp = dir.join(SEEDED_HASH_FILE);
    let bundled_hash = skill_sha256(text);
    if file.exists() {
        let Ok(existing) = fs::read_to_string(&file) else {
            return Ok(());
        };
        let existing_hash = skill_sha256(&existing);
        if existing_hash == bundled_hash {
            if fs::read_to_string(&stamp).ok().as_deref().map(str::trim)
                != Some(bundled_hash.as_str())
            {
                let _ = fs::write(&stamp, format!("{bundled_hash}\n"));
            }
            return Ok(());
        }
        let recorded = fs::read_to_string(&stamp)
            .ok()
            .map(|value| value.trim().to_owned());
        let unmodified = recorded.as_deref() == Some(existing_hash.as_str())
            || is_legacy_seeded(name, &existing_hash);
        if !unmodified {
            return Ok(());
        }
    }
    fs::create_dir_all(&dir)?;
    fs::write(&file, text)?;
    fs::write(&stamp, format!("{bundled_hash}\n"))?;
    Ok(())
}

/// Whether `name` is a skill Sikemux ships, which every host keeps as its own build has it.
pub fn is_built_in(name: &str) -> bool {
    BUILT_IN.iter().any(|(shipped, _)| *shipped == name)
}

/// Puts the skills Sikemux ships in the library, replacing an older copy of built-in skills and
/// seeding or refreshing unmodified editable default skills without clobbering user edits.
pub fn place_built_in(data_dir: &Path) -> std::io::Result<()> {
    let library = ready_library(data_dir)?;
    for (name, text) in BUILT_IN {
        let file = library.join(name).join(SKILL_FILE);
        if fs::read_to_string(&file).is_ok_and(|kept| kept == *text) {
            continue;
        }
        fs::create_dir_all(library.join(name))?;
        fs::write(file, text)?;
    }
    for (name, text) in DEFAULT_EDITABLE {
        place_default_editable(&library, name, text)?;
    }
    Ok(())
}

/// Reads an editable default skill's body from `data_dir` if present, falling back to the shipped default.
pub fn default_skill_body(data_dir: Option<&Path>, name: &str) -> Option<String> {
    if let Some(dir) = data_dir {
        if let Some((_, text)) = read_instructions(dir, name) {
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    DEFAULT_EDITABLE
        .iter()
        .find(|(shipped, _)| *shipped == name)
        .map(|(_, text)| body(text).trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// The library, made if it is missing, so an agent is never pointed at a folder that is not there.
pub fn ready_library(data_dir: &Path) -> std::io::Result<PathBuf> {
    let library = library(data_dir);
    fs::create_dir_all(&library)?;
    Ok(library)
}

/// Builds a skill's folder beside the library's others under a hidden name,
/// and moves it into place only once `fill` has finished, so a failure never
/// leaves a half-made skill behind to block its name.
fn place(
    data_dir: &Path,
    name: &str,
    fill: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Skill, String> {
    let library = ready_library(data_dir).map_err(|error| error.to_string())?;
    let folder = library.join(name);
    if folder.exists() {
        return Err(format!(
            "A skill named {name} already exists; remove it first or pick another name"
        ));
    }
    let staging = library.join(format!(".{name}-{}", uuid::Uuid::new_v4()));
    let placed = fs::create_dir_all(&staging)
        .map_err(|error| error.to_string())
        .and_then(|()| fill(&staging))
        .and_then(|()| fs::rename(&staging, &folder).map_err(|error| error.to_string()));
    if let Err(error) = placed {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    read_skill(&folder).ok_or_else(|| format!("{name} was made but could not be read back"))
}

/// The skills in the library, by name. A folder without a readable `SKILL.md` is left out.
pub fn list(data_dir: &Path) -> Vec<Skill> {
    list_in(&library(data_dir))
}

pub fn read_instructions(data_dir: &Path, name: &str) -> Option<(Skill, String)> {
    check_name(name).ok()?;
    let skill = read_skill(&library(data_dir).join(name))
        .filter(|skill| skill.name == name)
        .or_else(|| list(data_dir).into_iter().find(|skill| skill.name == name))?;
    let text = instructions_in(&skill.path)?;
    Some((skill, text))
}

/// The instructions of the skill in `folder`: its `SKILL.md` past the lines naming it.
pub fn instructions_in(folder: &Path) -> Option<String> {
    let text = fs::read_to_string(folder.join(SKILL_FILE)).ok()?;
    Some(body(&text).trim().to_owned())
}

fn body(text: &str) -> &str {
    let Some(rest) = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    else {
        return text;
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim() == "---" {
            return rest.get(offset..).unwrap_or_default();
        }
    }
    text
}

/// The skills in any skills folder, such as an agent's own `~/.claude/skills`.
pub fn list_in(folder: &Path) -> Vec<Skill> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut skills: Vec<Skill> = entries
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| read_skill(&entry.path()))
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

fn read_skill(folder: &Path) -> Option<Skill> {
    let text = fs::read_to_string(folder.join(SKILL_FILE)).ok()?;
    let folder_name = folder.file_name()?.to_str()?.to_string();
    let (name, description) = frontmatter(&text);
    Some(Skill {
        name: name.unwrap_or(folder_name),
        description: description.unwrap_or_default(),
        path: folder.to_path_buf(),
    })
}

/// The `name` and `description` a `SKILL.md` declares between its `---` lines.
pub fn frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let block: Vec<&str> = lines.take_while(|line| line.trim() != "---").collect();
    (field(&block, "name"), field(&block, "description"))
}

fn field(block: &[&str], key: &str) -> Option<String> {
    let start = block.iter().position(|line| {
        line.split_once(':')
            .is_some_and(|(found, _)| found.trim() == key && !line.starts_with(' '))
    })?;
    let (_, value) = block.get(start)?.split_once(':')?;
    let value = value.trim();
    let text = if value == ">" || value == "|" || value == ">-" || value == "|-" {
        block
            .iter()
            .skip(start + 1)
            .take_while(|line| line.starts_with(' ') || line.is_empty())
            .map(|line| line.trim())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        unquote(value)
    };
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn unquote(value: &str) -> String {
    if let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return inner.replace("''", "'");
    }
    value.to_string()
}

/// A skill name is lowercase letters, digits and single hyphens, as agents require.
pub fn check_name(name: &str) -> Result<(), String> {
    let well_formed = !name.is_empty()
        && name.len() <= NAME_MAX
        && name
            .chars()
            .all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--");
    if well_formed {
        Ok(())
    } else {
        Err(format!(
            "'{name}' is not a skill name: use 1 to {NAME_MAX} lowercase letters, digits and single hyphens, like deploy-preview"
        ))
    }
}

/// Writes a new skill into the library. An existing skill of that name is left alone.
pub fn create(data_dir: &Path, name: &str, description: &str, body: &str) -> Result<Skill, String> {
    check_name(name)?;
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.is_empty() || description.len() > DESCRIPTION_MAX {
        return Err(format!(
            "description must say in 1 to {DESCRIPTION_MAX} characters what the skill does and when to use it"
        ));
    }
    if body.len() > BODY_MAX {
        return Err(format!("body must be at most {BODY_MAX} bytes"));
    }
    let quoted = description.replace('\\', "\\\\").replace('"', "\\\"");
    let text = format!(
        "---\nname: {name}\ndescription: \"{quoted}\"\n---\n\n{}\n",
        body.trim()
    );
    place(data_dir, name, |folder| {
        fs::write(folder.join(SKILL_FILE), text).map_err(|error| error.to_string())
    })
}

/// Copies a skill folder into the library under the name its `SKILL.md` declares.
pub fn install_folder(data_dir: &Path, source: &Path) -> Result<Skill, String> {
    let text = fs::read_to_string(source.join(SKILL_FILE))
        .map_err(|_| format!("{} has no {SKILL_FILE}", source.display()))?;
    let name = match frontmatter(&text).0 {
        Some(name) => name,
        None => source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string(),
    };
    check_name(&name)?;
    place(data_dir, &name, |folder| {
        copy_folder(source, folder, &mut Vec::new()).map_err(|error| {
            format!(
                "{} could not be copied, so it was left where it is: {error}",
                source.display()
            )
        })
    })
}

/// Copies a folder, following links so a skill that links a script or a
/// folder from elsewhere arrives whole. A link that is broken, or that leads
/// back into a folder being copied, fails the copy.
fn copy_folder(from: &Path, to: &Path, copying: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let real = sikemux_process::files::real_path(from)?;
    if copying.contains(&real) {
        return Err(std::io::Error::other(format!(
            "{} links back into itself",
            from.display()
        )));
    }
    copying.push(real);
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == ".git" {
            continue;
        }
        let path = entry.path();
        let target = to.join(entry.file_name());
        if fs::metadata(&path)?.is_dir() {
            copy_folder(&path, &target, copying)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    copying.pop();
    Ok(())
}

/// Clones a Git repository and installs the skill at its root, or in `subfolder` of it.
pub fn install_git(data_dir: &Path, url: &str, subfolder: Option<&str>) -> Result<Skill, String> {
    if !(url.starts_with("https://") || url.starts_with("git@") || url.starts_with("ssh://")) {
        return Err("A Git source must be an https://, ssh:// or git@ URL".into());
    }
    if subfolder.is_some_and(|path| {
        Path::new(path)
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    }) {
        return Err("subfolder must be a plain path inside the repository".into());
    }
    let scratch = data_dir.join(format!(".skill-download-{}", uuid::Uuid::new_v4()));
    let result = clone(url, &scratch).and_then(|()| {
        let source = subfolder.map_or_else(|| scratch.clone(), |path| scratch.join(path));
        install_folder(data_dir, &source)
    });
    let _ = fs::remove_dir_all(&scratch);
    result
}

/// Clones without ever waiting on the person: Git and SSH may not ask for a
/// password or a new host key, and a clone that runs too long is stopped.
fn clone(url: &str, into: &Path) -> Result<(), String> {
    let mut command = sikemux_process::user_environment::command("git");
    command
        .args(["clone", "--depth", "1", "--quiet", url])
        .arg(into)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(sikemux_process::command::Stdio::null())
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::piped());
    if sikemux_process::user_environment::var("GIT_SSH_COMMAND").is_none() {
        command.env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=20",
        );
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("git could not run: {error}"))?;
    let deadline = std::time::Instant::now() + CLONE_LIMIT;
    loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
                }
                return Err(format!("git clone failed: {}", stderr.trim()));
            }
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "git clone took longer than {} seconds and was stopped",
                    CLONE_LIMIT.as_secs()
                ));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(200)),
        }
    }
}

pub fn remove(data_dir: &Path, name: &str) -> Result<(), String> {
    check_name(name)?;
    let folder = library(data_dir).join(name);
    if !folder.is_dir() {
        return Err(format!("No Sikemux skill is named {name}"));
    }
    fs::remove_dir_all(&folder).map_err(|error| error.to_string())
}

/// A Claude Code plugin named `sikemux` whose skills are the library, made
/// ready for `--plugin-dir`. Its skills show in Claude as `sikemux:<name>`.
pub fn claude_plugin(data_dir: &Path) -> std::io::Result<PathBuf> {
    let skills = ready_library(data_dir)?;
    let plugin = data_dir.join(CLAUDE_PLUGIN);
    let manifest = plugin.join(".claude-plugin");
    fs::create_dir_all(&manifest)?;
    fs::write(
        manifest.join("plugin.json"),
        "{\n  \"name\": \"sikemux\",\n  \"description\": \"Skills made or installed in Sikemux\"\n}\n",
    )?;
    let link = plugin.join("skills");
    if fs::read_link(&link).ok().as_deref() != Some(skills.as_path()) {
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir(&link);
        crate::os::symlink(&skills, &link)?;
    }
    Ok(plugin)
}

/// A workspace root containing `.agents/skills` linked to the Sikemux skills library,
/// handed to Antigravity via `--add-dir` without writing into `~/.gemini`.
pub fn antigravity_workspace(data_dir: &Path) -> std::io::Result<PathBuf> {
    let skills = ready_library(data_dir)?;
    let workspace = data_dir.join(ANTIGRAVITY_SKILLS);
    let agents = workspace.join(".agents");
    fs::create_dir_all(&agents)?;
    let link = agents.join("skills");
    if fs::read_link(&link).ok().as_deref() != Some(skills.as_path()) {
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir(&link);
        crate::os::symlink(&skills, &link)?;
    }
    Ok(workspace)
}

#[cfg(test)]
mod tests {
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
}
