use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const SKILL_FILE: &str = "SKILL.md";

/// Names of skills Sikemux ships read-only in every host's library.
pub const BUILT_IN_NAMES: &[&str] = &["project-setup"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Whether `name` is a skill Sikemux ships, which every host keeps as its own build has it.
pub fn is_built_in(name: &str) -> bool {
    BUILT_IN_NAMES.contains(&name)
}

/// The instructions of the skill in `folder`: its `SKILL.md` past the lines naming it.
pub fn instructions_in(folder: &Path) -> Option<String> {
    let text = fs::read_to_string(folder.join(SKILL_FILE)).ok()?;
    Some(body(&text).trim().to_owned())
}

pub fn body(text: &str) -> &str {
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
