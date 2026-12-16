use serde::{Deserialize, Serialize};

use crate::chat::TriggerWhen;
use crate::memory::Learned;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playbook {
    pub rules: Vec<Entry>,
    pub notes: Vec<Entry>,
    pub landing: Landing,
    pub automation: Vec<RunsAlone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<crate::slice::Decision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graduation_candidates: Vec<GraduationCandidate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_routes: Vec<RoleRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_home: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraduationCandidate {
    pub id: String,
    pub project: String,
    pub pattern: String,
    pub proposed_rule: String,
    pub sample_question: String,
    pub picked_label: String,
    pub matches: u32,
    pub total: u32,
    pub match_pct: u8,
    pub overrules: u32,
    pub last_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleCandidate {
    pub cli: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleRoute {
    pub role: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<RoleCandidate>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    pub learned: Learned,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub knowledge: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchored_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "crate::memory::Store::is_project")]
    pub store: crate::memory::Store,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<Learned>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub someone: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub theirs: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<crate::memory::MoveOffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shut: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub org_targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Landing {
    pub lands: Lands,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub means: Option<crate::turn::LandedMeans>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Lands {
    #[default]
    Agents,
    Person,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Auto {
    pub slots: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling: Option<u32>,
    pub builder: AutoAgent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<AutoAgent>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunsAlone {
    Auto(Box<Auto>),
    Trigger {
        id: u64,
        title: String,
        when: TriggerWhen,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_at: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set: Option<Box<Learned>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paused: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        from_github: bool,
    },
}
