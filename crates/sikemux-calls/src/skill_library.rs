use serde::{Deserialize, Serialize};
use sikemux_agents::skills::Skill;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnSkills {
    pub agent: String,
    pub folder: PathBuf,
    pub skills: Vec<Skill>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsOverview {
    pub library: PathBuf,
    pub skills: Vec<Skill>,
    pub own: Vec<OwnSkills>,
    pub clashes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSkillAdded {
    pub agent: String,
    pub name: String,
    pub path: PathBuf,
}

#[derive(Serialize, Deserialize)]
pub struct NewSkill {
    pub name: String,
    pub description: String,
    pub body: String,
}

#[derive(Serialize, Deserialize)]
pub struct Source {
    pub source: String,
    pub subfolder: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Named {
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub struct Located {
    pub path: PathBuf,
}
