//! A log of the messages between agents in each project: who sent what kind
//! to whom, when, and what became of it. One line of JSON each, never the
//! text, in a file per project that starts over once it fills, keeping the
//! one before. Questions asked aside, by this person's agents or a teammate's, are kept the
//! same way in a log of their own, with their text.

pub use sikemux_calls::messages::MessageOutcome;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::sync::Locked;

use super::MessageKind;

const FOLDER: &str = "agent-messages";
const MAX_FILE_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_READ: usize = 500;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageEntry {
    pub at: u64,
    /// The sending agent's id, or a [`super::Sender`]'s; unknown for a message that came back
    /// unread.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// What the sender was called then, as its name goes once it closes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MessageKind>,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_name: Option<String>,
    pub outcome: MessageOutcome,
}

/// A question one agent asked about another and the answer it got, in place of its turns.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AskEntry {
    pub at: u64,
    /// The asking agent's id; for a teammate's agent, which has no id here, its name.
    pub from: String,
    pub from_name: String,
    /// The agent whose work answered; empty when nobody held the task.
    pub to: String,
    pub to_name: String,
    pub question: String,
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teammate: Option<Teammate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

/// The person in one of this account's orgs whose agent asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Teammate {
    pub org: String,
    pub member: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// The program their agent that asked runs on, which picks its mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cli: Option<String>,
}

pub(crate) struct MessageLog<T = MessageEntry> {
    folder: Option<PathBuf>,
    /// When each project last logged a message, held while writing.
    latest: Mutex<BTreeMap<String, u64>>,
    entry: std::marker::PhantomData<T>,
}

impl MessageLog {
    /// Without a data folder nothing is logged.
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self::in_folder(data_dir, FOLDER)
    }
}

impl<T: Serialize + DeserializeOwned> MessageLog<T> {
    pub(crate) fn in_folder(data_dir: Option<&Path>, folder: &str) -> Self {
        Self {
            folder: data_dir.map(|dir| dir.join(folder)),
            latest: Mutex::new(BTreeMap::new()),
            entry: std::marker::PhantomData,
        }
    }

    /// When each project last logged a message since the core started, so a
    /// client reads a project's log again when its time changes.
    pub(crate) fn latest(&self) -> BTreeMap<String, u64> {
        self.latest.locked().clone()
    }

    fn files(&self, project: &str) -> Option<(PathBuf, PathBuf)> {
        let folder = self.folder.as_ref()?;
        let digest = hex::encode(Sha256::digest(project.as_bytes()));
        let stem = digest.get(..16).unwrap_or(&digest);
        Some((
            folder.join(format!("{stem}.jsonl")),
            folder.join(format!("{stem}.old.jsonl")),
        ))
    }

    pub(crate) fn append(&self, project: &str, at: u64, entry: &T) {
        let Some((current, old)) = self.files(project) else {
            return;
        };
        let Ok(mut line) = serde_json::to_vec(entry) else {
            return;
        };
        line.push(b'\n');
        let mut latest = self.latest.locked();
        latest.insert(project.to_owned(), at);
        let full = std::fs::metadata(&current)
            .is_ok_and(|file| file.len() + line.len() as u64 > MAX_FILE_BYTES);
        let written = (|| {
            if full {
                std::fs::rename(&current, &old)?;
            }
            if let Some(folder) = current.parent() {
                sikemux_process::files::private_folder(folder)?;
            }
            let mut options = sikemux_process::files::private_options();
            options.create(true).append(true);
            options.open(&current)?.write_all(&line)
        })();
        if let Err(error) = written {
            eprintln!("sikemux core: a message between agents was not logged: {error}");
        }
    }

    /// The project's latest entries, newest first, at most `limit`.
    pub(crate) fn read(&self, project: &str, limit: usize) -> Vec<T> {
        let Some((current, old)) = self.files(project) else {
            return Vec::new();
        };
        let _writing = self.latest.locked();
        let mut entries = Vec::new();
        for path in [current, old] {
            let Ok(file) = std::fs::File::open(path) else {
                continue;
            };
            let mut lines: Vec<T> = std::io::BufReader::new(file)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| sikemux_base::json::from_str(&line).ok())
                .collect();
            lines.reverse();
            entries.extend(lines);
            if entries.len() >= limit {
                break;
            }
        }
        entries.truncate(limit);
        entries
    }
}
