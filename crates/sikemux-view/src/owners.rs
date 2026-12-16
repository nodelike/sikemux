use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Owners {
    pub authors: Vec<LineAuthor>,
    pub files: Vec<FileOwners>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineAuthor {
    pub agent_id: String,
    pub name: String,
    pub cli: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub feed: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<String>,
    #[serde(skip)]
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileOwners {
    pub path: String,
    pub lines: Vec<LineRun>,
    pub removed: Vec<LineRemoval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<LineNote>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineNote {
    pub line: u64,
    pub named: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineRun {
    pub start: u64,
    pub count: u64,
    pub author: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineRemoval {
    pub at: u64,
    pub author: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CommitLines {
    pub authors: Vec<LineNamed>,
    pub files: Vec<FileOwners>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineNamed {
    pub name: String,
}

impl Owners {
    pub fn writers(&self) -> impl Iterator<Item = (usize, &LineAuthor)> {
        let wrote: HashSet<usize> = self
            .files
            .iter()
            .flat_map(|file| {
                let lines = file.lines.iter().map(|run| run.author);
                lines.chain(file.removed.iter().map(|removal| removal.author))
            })
            .collect();
        self.authors
            .iter()
            .enumerate()
            .filter(move |(at, _)| wrote.contains(at))
    }
}

impl LineAuthor {
    pub fn agents(&self) -> impl Iterator<Item = &str> {
        let own = self.shared.is_empty().then_some(&self.agent_id);
        own.into_iter().chain(&self.shared).map(String::as_str)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckoutParams {
    pub dir: PathBuf,
    #[serde(default)]
    pub staged: bool,
}

pub type Wrote = BTreeMap<String, Vec<(u64, u64)>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOwner {
    pub name: String,
    pub cli: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sikemux: Option<String>,
    pub chat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Wrote>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommitParams {
    pub dir: PathBuf,
    pub commit: String,
}
