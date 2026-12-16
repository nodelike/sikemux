use std::borrow::Cow;

use serde::{Deserialize, Serialize};

pub const MAX_PROJECTS: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SessionMatch {
    pub cli: Cow<'static, str>,
    pub session_id: String,
    pub title: String,
    pub project: String,
    /// When it was last written to, in Unix milliseconds.
    pub active_at: u64,
    /// Lines of the conversation the words were found in.
    pub snippets: Vec<String>,
    #[serde(skip)]
    pub score: f32,
    /// The account folder of the CLI that saved it, when not the default one.
    #[serde(skip)]
    pub config_path: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FoundProject {
    /// `owner/name` from the remote, or the folder's name.
    pub name: String,
    pub path: String,
    /// The chats Recent will list under it, those that ran in this very folder.
    pub chats: u32,
    pub active_ms: u64,
    pub suggested: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FoundProjects {
    pub projects: Vec<FoundProject>,
    /// The scan stopped at a limit, so older folders may be missing.
    pub partial: bool,
}

/// Where the last page ended. Sessions are ordered newest first, then by
/// provider and a key that is stable for each provider, so equal times never
/// repeat or skip a row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentCursor {
    pub at_ms: u64,
    pub agent: String,
    pub key: String,
}

/// A line of a session that holds the words looked for, in runs that alternate between
/// the words found and what is around them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundLine {
    pub runs: Vec<FoundRun>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundRun {
    pub text: String,
    /// Whether these are words looked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub found: bool,
}

impl FoundLine {
    /// The first words that matched, for a find in the chat to look for.
    pub fn first_found(&self) -> Option<&str> {
        let run = self.runs.iter().find(|run| run.found)?;
        Some(&run.text)
    }
}
