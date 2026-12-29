//! The search manifest: a compact list of everything findable, which each device downloads,
//! opens and indexes itself, so no server ever reads it.

use std::collections::BTreeMap;
use std::io;

use serde::{Deserialize, Serialize};

const FORMAT: u32 = 1;
const ZSTD_LEVEL: i32 = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordKind {
    Session,
    Artifact,
    /// A decision, rule, lesson or receipt.
    Memory,
    Space,
    Prompt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub kind: RecordKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    /// Milliseconds since the epoch; 0 when unknown.
    #[serde(default)]
    pub at: i64,
}

type Key = (RecordKind, String);

/// What changed between one version of the manifest and the next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    pub from: u64,
    pub version: u64,
    pub upsert: Vec<Record>,
    pub remove: Vec<Key>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    version: u64,
    records: BTreeMap<Key, Record>,
}

#[derive(Serialize, Deserialize)]
struct Payload {
    format: u32,
    version: u64,
    records: Vec<Record>,
}

fn pack(value: &impl Serialize) -> io::Result<Vec<u8>> {
    zstd::stream::encode_all(serde_json::to_vec(value)?.as_slice(), ZSTD_LEVEL)
}

fn unpack<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    Ok(sikemux_base::json::from_slice(&zstd::stream::decode_all(
        bytes,
    )?)?)
}

impl Manifest {
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    /// Takes in the records that changed, answering the delta to publish if any really did.
    pub fn update(&mut self, upsert: Vec<Record>, remove: Vec<Key>) -> Option<Delta> {
        let upsert: Vec<Record> = upsert
            .into_iter()
            .filter(|record| {
                let key = (record.kind, record.id.clone());
                let changed = self.records.get(&key) != Some(record);
                if changed {
                    self.records.insert(key, record.clone());
                }
                changed
            })
            .collect();
        let remove: Vec<Key> = remove
            .into_iter()
            .filter(|key| self.records.remove(key).is_some())
            .collect();
        if upsert.is_empty() && remove.is_empty() {
            return None;
        }
        self.version += 1;
        Some(Delta {
            from: self.version - 1,
            version: self.version,
            upsert,
            remove,
        })
    }

    /// Takes `all` as everything there is now, so what it leaves out is removed.
    pub fn replace(&mut self, all: Vec<Record>) -> Option<Delta> {
        // Of two records with one key, the later stands.
        let all: BTreeMap<Key, Record> = (all.into_iter())
            .map(|record| ((record.kind, record.id.clone()), record))
            .collect();
        let gone = (self.records.keys())
            .filter(|key| !all.contains_key(*key))
            .cloned()
            .collect();
        self.update(all.into_values().collect(), gone)
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        pack(&Payload {
            format: FORMAT,
            version: self.version,
            records: self.records.values().cloned().collect(),
        })
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let payload: Payload = unpack(bytes)?;
        if payload.format != FORMAT {
            return Err(io::Error::other("unknown search manifest format"));
        }
        Ok(Self {
            version: payload.version,
            records: (payload.records.into_iter())
                .map(|record| ((record.kind, record.id.clone()), record))
                .collect(),
        })
    }
}

impl Delta {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        pack(self)
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        unpack(bytes)
    }
}
