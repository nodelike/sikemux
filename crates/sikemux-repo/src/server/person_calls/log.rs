//! Each project's calls as a file of lines, one JSON entry each: raised, shown on a client,
//! answered, what came of it. Lines are only ever added. A file that fills starts over, keeping the
//! one before, and opens with every call still open so none is lost.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_view::calls::{
    CallAnswer, CallAsker, CallForwarded, CallOutcome, CallUpdating, PersonCall,
};
use sikemux_view::teammates::Teammate;

use super::{Also, Source};

const FOLDER: &str = "person-calls";
const MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "event")]
pub enum Entry {
    /// Put to the person, or written again whole at the top of a new file.
    #[serde(rename_all = "camelCase")]
    Raised {
        call: Box<PersonCall>,
        source: Source,
        /// What else raised the same call and waits on its answer.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        also: Vec<Also>,
        /// The option that lets what it holds run, on a call where one does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        yes: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Another agent waits on it, raising it again from `source`.
    #[serde(rename_all = "camelCase")]
    Joined {
        id: String,
        asker: CallAsker,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<Source>,
        at: u64,
    },
    #[serde(rename_all = "camelCase")]
    Answered { id: String, answer: CallAnswer },
    /// It waits on the person again, as when an answer could not reach its asker.
    #[serde(rename_all = "camelCase")]
    Reopened { id: String, at: u64 },
    /// What its yes lets run started running.
    #[serde(rename_all = "camelCase")]
    Started { id: String, at: u64 },
    /// An agent that waited on it no longer does, while others still do.
    #[serde(rename_all = "camelCase")]
    Left { id: String, source: Source, at: u64 },
    /// Its asker changed what it asks while it was open.
    #[serde(rename_all = "camelCase")]
    Edited {
        id: String,
        call: Box<PersonCall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// Live updating status changed (replied, updating, updated, stopped without update, or cleared).
    #[serde(rename_all = "camelCase")]
    Updating {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updating: Option<CallUpdating>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replied_version: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_at: Option<u64>,
        #[serde(default)]
        wake_snooze: bool,
        at: u64,
    },
    /// A linked artifact on this open call got a new version.
    #[serde(rename_all = "camelCase")]
    PageUpdated {
        id: String,
        page_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<CallAsker>,
        at: u64,
    },
    /// The person snoozed it until `until`, or unsnoozed it with none.
    #[serde(rename_all = "camelCase")]
    Snoozed {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<u64>,
        at: u64,
    },
    /// The person forwarded this open call to a teammate.
    #[serde(rename_all = "camelCase")]
    Forwarded {
        id: String,
        forwarded: CallForwarded,
    },
    /// The person reclaimed a forwarded call back onto their own Story Deck.
    #[serde(rename_all = "camelCase")]
    Reclaimed { id: String, at: u64 },
    /// A teammate pressed Send back on a forwarded call.
    #[serde(rename_all = "camelCase")]
    Returned { id: String, by: Teammate, at: u64 },
    /// What came of it; with no answer, it closes.
    #[serde(rename_all = "camelCase")]
    Came { id: String, outcome: CallOutcome },
    /// It went on in the file of the project its own merged into, or came back from.
    #[serde(rename_all = "camelCase")]
    Moved { id: String, at: u64 },
}

impl Entry {
    pub fn id(&self) -> &str {
        match self {
            Entry::Raised { call, .. } | Entry::Edited { call, .. } => &call.id,
            Entry::Joined { id, .. }
            | Entry::Answered { id, .. }
            | Entry::Reopened { id, .. }
            | Entry::Left { id, .. }
            | Entry::Started { id, .. }
            | Entry::Updating { id, .. }
            | Entry::PageUpdated { id, .. }
            | Entry::Snoozed { id, .. }
            | Entry::Forwarded { id, .. }
            | Entry::Reclaimed { id, .. }
            | Entry::Returned { id, .. }
            | Entry::Moved { id, .. }
            | Entry::Came { id, .. } => id,
        }
    }
}

#[derive(Clone)]
pub struct CallLog {
    folder: Option<PathBuf>,
}

impl CallLog {
    /// Without a data folder nothing is kept.
    pub fn new(data_dir: Option<&Path>) -> Self {
        Self {
            folder: data_dir.map(|dir| dir.join(FOLDER)),
        }
    }

    pub fn has_folder(&self) -> bool {
        self.folder.is_some()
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

    /// Adds `entry` to its project's file, and when `sure`, on to the disk itself before
    /// answering. A file too full to take it starts over with what `still_open` gives first.
    pub fn append(
        &self,
        project: &str,
        entry: &Entry,
        sure: bool,
        still_open: impl FnOnce() -> Vec<Entry>,
    ) -> Result<(), String> {
        let Some((current, old)) = self.files(project) else {
            return Ok(());
        };
        let line = line_of(entry).map_err(|error| error.to_string())?;
        let full = std::fs::metadata(&current)
            .is_ok_and(|file| file.len() + line.len() as u64 > MAX_FILE_BYTES);
        let written = (|| {
            let mut lines = Vec::new();
            if full {
                std::fs::rename(&current, &old)?;
                for carried in still_open() {
                    lines.extend(line_of(&carried)?);
                }
            }
            if !full && !ends_a_line(&current) {
                lines.push(b'\n');
            }
            lines.extend(line);
            if let Some(folder) = current.parent() {
                sikemux_process::files::private_folder(folder)?;
            }
            let mut options = sikemux_process::files::private_options();
            options.create(true).append(true);
            let mut file = options.open(&current)?;
            file.write_all(&lines)?;
            if sure {
                file.sync_data()?;
            }
            Ok(())
        })();
        written.map_err(|error: std::io::Error| error.to_string())
    }

    /// Every entry kept for `project`, oldest first, or `None` when nothing is kept here or a
    /// file of it could not be read.
    pub fn read_project(&self, project: &str) -> Option<Vec<Entry>> {
        let (current, old) = self.files(project)?;
        Self::read(&old, &current)
    }

    fn read(old: &Path, current: &Path) -> Option<Vec<Entry>> {
        let mut entries = Vec::new();
        for path in [old, current] {
            let bytes = match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            entries.extend(
                (bytes.split(|byte| *byte == b'\n'))
                    .filter_map(|line| sikemux_base::json::from_slice::<Entry>(line).ok()),
            );
        }
        Some(entries)
    }

    /// Every entry kept, oldest first, each project's on their own.
    pub fn read_all(&self) -> Vec<Vec<Entry>> {
        let Some(folder) = &self.folder else {
            return Vec::new();
        };
        let Ok(listed) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        let stems: BTreeSet<String> = (listed.flatten())
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let stem = name.strip_suffix(".jsonl")?;
                Some(stem.strip_suffix(".old").unwrap_or(stem).to_owned())
            })
            .collect();
        (stems.iter())
            .filter_map(|stem| {
                let old = folder.join(format!("{stem}.old.jsonl"));
                Self::read(&old, &folder.join(format!("{stem}.jsonl")))
            })
            .collect()
    }
}

/// Whether the file at `path` is empty or its last line is whole, as one cut off by a crash is
/// not: the next entry then starts a line of its own.
fn ends_a_line(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return true;
    };
    let mut last = [0u8; 1];
    match file.seek(SeekFrom::End(-1)) {
        Ok(_) => file.read_exact(&mut last).is_err() || last[0] == b'\n',
        Err(_) => true,
    }
}

fn line_of(entry: &Entry) -> std::io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    Ok(line)
}
