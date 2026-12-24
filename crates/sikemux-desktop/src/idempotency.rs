//! Bounded per-session TTL cache for mutating desktop action idempotency keys.
//!
//! Prevents retried tool calls from double-clicking or double-typing while detecting
//! accidental key reuse across conflicting payloads.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const DEFAULT_IDEMPOTENCY_TTL: Duration = Duration::from_secs(300);
pub const DEFAULT_IDEMPOTENCY_MAX_ENTRIES: usize = 128;

#[derive(Clone, Debug)]
struct CachedOutcome {
    fingerprint: String,
    response: Value,
    inserted_at: Instant,
    expires_at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IdempotencyLookup {
    Miss,
    Hit(Value),
    Conflict,
}

#[derive(Clone, Debug)]
pub struct IdempotencyCache {
    ttl: Duration,
    max_entries: usize,
    entries: HashMap<String, CachedOutcome>,
}

impl Default for IdempotencyCache {
    fn default() -> Self {
        Self::with_limits(DEFAULT_IDEMPOTENCY_TTL, DEFAULT_IDEMPOTENCY_MAX_ENTRIES)
    }
}

impl IdempotencyCache {
    pub fn with_limits(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            entries: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn prune_expired(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.expires_at > now);
    }

    pub fn check(&mut self, key: &str, fingerprint: &str) -> IdempotencyLookup {
        self.check_at(key, fingerprint, Instant::now())
    }

    pub fn check_at(&mut self, key: &str, fingerprint: &str, now: Instant) -> IdempotencyLookup {
        self.prune_expired(now);
        let Some(entry) = self.entries.get(key) else {
            return IdempotencyLookup::Miss;
        };
        if entry.fingerprint != fingerprint {
            return IdempotencyLookup::Conflict;
        }
        let mut replay = entry.response.clone();
        if let Some(map) = replay.as_object_mut() {
            map.insert("idempotentReplay".into(), Value::Bool(true));
        }
        IdempotencyLookup::Hit(replay)
    }

    pub fn record(&mut self, key: String, fingerprint: String, response: Value) {
        self.record_at(key, fingerprint, response, Instant::now());
    }

    pub fn record_at(&mut self, key: String, fingerprint: String, response: Value, now: Instant) {
        self.prune_expired(now);
        if !self.entries.contains_key(&key) {
            while self.entries.len() >= self.max_entries {
                let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.inserted_at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(
            key,
            CachedOutcome {
                fingerprint,
                response,
                inserted_at: now,
                expires_at: now + self.ttl,
            },
        );
    }
}

/// Computes a deterministic SHA-256 fingerprint for a desktop action payload,
/// ignoring the idempotency key field itself and sorting object keys recursively
/// so key ordering differences never produce false conflicts.
pub fn canonical_fingerprint(scope: &str, params: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(scope.as_bytes());
    hasher.update(b"\0");
    write_canonical_value(&mut hasher, params, true);
    hex::encode(hasher.finalize())
}

fn write_canonical_value(hasher: &mut Sha256, value: &Value, is_root: bool) {
    match value {
        Value::Null => hasher.update(b"null"),
        Value::Bool(b) => hasher.update(if *b {
            b"true".as_slice()
        } else {
            b"false".as_slice()
        }),
        Value::Number(n) => {
            hasher.update(b"num:");
            hasher.update(n.to_string().as_bytes());
        }
        Value::String(s) => {
            hasher.update(b"str:");
            hasher.update((s.len() as u64).to_le_bytes());
            hasher.update(s.as_bytes());
        }
        Value::Array(items) => {
            hasher.update(b"[");
            for item in items {
                write_canonical_value(hasher, item, false);
                hasher.update(b",");
            }
            hasher.update(b"]");
        }
        Value::Object(map) => {
            hasher.update(b"{");
            let mut keys: Vec<&str> = map
                .keys()
                .map(String::as_str)
                .filter(|k| {
                    !(is_root
                        && (*k == "idempotencyKey" || *k == "idempotency_key" || *k == "optional"))
                })
                .collect();
            keys.sort_unstable();
            for key in keys {
                hasher.update((key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                hasher.update(b":");
                if let Some(val) = map.get(key) {
                    write_canonical_value(hasher, val, false);
                }
                hasher.update(b";");
            }
            hasher.update(b"}");
        }
    }
}
