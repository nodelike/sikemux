//! Host-signed single-use exact-call authorization gate for MCP and external tool calls.
//!
//! Each human approval grant is bound cryptographically at the host boundary to the exact
//! 5-tuple `(agent_scope, server_registration_fingerprint, tool_name, tool_schema_digest,
//! canonical_args_digest)`, signed with an ephemeral host-only HMAC-SHA256 key, and consumed
//! atomically at execution time so replay, schema drift, argument tampering, scope confusion,
//! or expired grants fail closed.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Default TTL (15 minutes) for host-signed single-use exact-call authorization tokens.
pub const DEFAULT_GRANT_TTL_MS: u64 = 15 * 60 * 1_000;

const BINDING_DOMAIN: &str = "sikemux.exact_call.binding.v1";
const TOKEN_DOMAIN: &str = "sikemux.exact_call.token.v1";
const HMAC_BLOCK_SIZE: usize = 64;

/// Recursively sorts all JSON object keys lexicographically so equivalent objects serialize
/// to identical bytes regardless of insertion order.
pub fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(key, _)| *key);
            let mut sorted = Map::with_capacity(entries.len());
            for (key, val) in entries {
                sorted.insert(key.clone(), canonicalize_json(val));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

/// Serializes `value` into deterministic compact canonical JSON bytes (sorted object keys).
pub fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(&canonicalize_json(value)).unwrap_or_default()
}

/// Computes the deterministic SHA-256 hex digest of `value` after canonical JSON normalization.
pub fn canonical_json_digest(value: &Value) -> String {
    hex::encode(Sha256::digest(canonical_json_bytes(value)))
}

/// Computes a deterministic registration fingerprint for an MCP server or plugin connector.
pub fn server_registration_fingerprint(
    server_id: &str,
    endpoint_url: Option<&str>,
    pinned_manifest_hash: Option<&str>,
) -> String {
    let descriptor = serde_json::json!({
        "serverId": server_id,
        "endpointUrl": endpoint_url,
        "pinnedManifestHash": pinned_manifest_hash,
    });
    canonical_json_digest(&descriptor)
}

/// The exact call identity bound to a single-use host-signed authorization token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactCallBinding {
    pub agent_scope: String,
    pub server_registration_fingerprint: String,
    pub tool_name: String,
    pub tool_schema_digest: String,
    pub canonical_args_digest: String,
}

impl ExactCallBinding {
    /// Builds a binding from raw JSON tool schema and call arguments, computing canonical
    /// SHA-256 digests for both.
    pub fn from_raw(
        agent_scope: impl Into<String>,
        server_registration_fingerprint: impl Into<String>,
        tool_name: impl Into<String>,
        tool_schema: &Value,
        arguments: &Value,
    ) -> Self {
        Self {
            agent_scope: agent_scope.into(),
            server_registration_fingerprint: server_registration_fingerprint.into(),
            tool_name: tool_name.into(),
            tool_schema_digest: canonical_json_digest(tool_schema),
            canonical_args_digest: canonical_json_digest(arguments),
        }
    }

    /// Computes the deterministic SHA-256 digest of all five binding fields.
    pub fn binding_digest(&self) -> String {
        let payload = serde_json::json!({
            "domain": BINDING_DOMAIN,
            "agentScope": self.agent_scope,
            "serverRegistrationFingerprint": self.server_registration_fingerprint,
            "toolName": self.tool_name,
            "toolSchemaDigest": self.tool_schema_digest,
            "canonicalArgsDigest": self.canonical_args_digest,
        });
        canonical_json_digest(&payload)
    }
}

/// A host-signed, single-use authorization token referencing one pending exact-call grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactCallToken {
    pub grant_id: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub binding_digest: String,
    pub signature: String,
}

/// Reasons a host-signed exact-call authorization check fails closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExactCallAuthError {
    InvalidTtl,
    InvalidSignature,
    UnknownOrConsumed,
    Expired { expires_at_ms: u64, now_ms: u64 },
    ScopeMismatch,
    ServerFingerprintMismatch,
    ToolNameMismatch,
    SchemaDrift,
    ArgsMismatch,
}

impl fmt::Display for ExactCallAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTtl => f.write_str("exact-call grant TTL must be greater than zero"),
            Self::InvalidSignature => {
                f.write_str("exact-call authorization token signature is invalid")
            }
            Self::UnknownOrConsumed => f.write_str(
                "exact-call authorization token is unknown or was already consumed (replay rejected)",
            ),
            Self::Expired { .. } => {
                f.write_str("exact-call authorization token has expired; request fresh approval")
            }
            Self::ScopeMismatch => {
                f.write_str("exact-call authorization token does not match the calling agent scope")
            }
            Self::ServerFingerprintMismatch => f.write_str(
                "server registration changed after approval; exact-call authorization rejected",
            ),
            Self::ToolNameMismatch => {
                f.write_str("exact-call authorization token does not match the target tool name")
            }
            Self::SchemaDrift => f.write_str(
                "tool schema drifted after approval; exact-call authorization rejected",
            ),
            Self::ArgsMismatch => f.write_str(
                "tool arguments changed after approval; exact-call authorization rejected",
            ),
        }
    }
}

impl std::error::Error for ExactCallAuthError {}

#[derive(Clone, Debug)]
struct PendingGrant {
    binding: ExactCallBinding,
    expires_at_ms: u64,
}

/// Host-boundary single-use exact-call authorization gate.
///
/// The signing key stays strictly inside the host process. Tokens cannot be forged,
/// replayed, re-scoped to another agent, or used after server registration, tool schema,
/// or canonical arguments change.
pub struct ExactCallAuthGate {
    signing_key: [u8; 32],
    grants: Mutex<HashMap<String, PendingGrant>>,
}

impl Default for ExactCallAuthGate {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ExactCallAuthGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExactCallAuthGate")
            .field("active_grants", &self.active_grant_count())
            .finish_non_exhaustive()
    }
}

impl ExactCallAuthGate {
    /// Creates a gate with a fresh ephemeral 256-bit host signing key.
    pub fn new() -> Self {
        Self::with_signing_key(random_bytes_32())
    }

    /// Creates a gate with an explicit 256-bit signing key (useful for deterministic tests).
    pub fn with_signing_key(signing_key: [u8; 32]) -> Self {
        Self {
            signing_key,
            grants: Mutex::new(HashMap::new()),
        }
    }

    /// Issues a host-signed single-use token valid for `ttl_ms` from the current wall clock.
    pub fn issue(
        &self,
        binding: ExactCallBinding,
        ttl_ms: u64,
    ) -> Result<ExactCallToken, ExactCallAuthError> {
        self.issue_at(binding, now_epoch_ms(), ttl_ms)
    }

    /// Issues a host-signed single-use token at an explicit timestamp `now_ms`.
    pub fn issue_at(
        &self,
        binding: ExactCallBinding,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<ExactCallToken, ExactCallAuthError> {
        if ttl_ms == 0 {
            return Err(ExactCallAuthError::InvalidTtl);
        }
        let expires_at_ms = now_ms.saturating_add(ttl_ms);
        let grant_id = random_grant_id();
        let binding_digest = binding.binding_digest();
        let signature = self.sign(&grant_id, now_ms, expires_at_ms, &binding_digest);

        let mut grants = self.lock_grants();
        grants.retain(|_, grant| now_ms <= grant.expires_at_ms);
        grants.insert(
            grant_id.clone(),
            PendingGrant {
                binding,
                expires_at_ms,
            },
        );

        Ok(ExactCallToken {
            grant_id,
            issued_at_ms: now_ms,
            expires_at_ms,
            binding_digest,
            signature,
        })
    }

    /// Verifies and atomically consumes `token` against `live_binding` using the current wall clock.
    pub fn consume(
        &self,
        token: &ExactCallToken,
        live_binding: &ExactCallBinding,
    ) -> Result<(), ExactCallAuthError> {
        self.consume_at(token, live_binding, now_epoch_ms())
    }

    /// Verifies and atomically consumes `token` against `live_binding` at timestamp `now_ms`.
    ///
    /// Fails closed on forged signatures, replay (already consumed), expiry, agent scope
    /// mismatch, server registration change, tool name mismatch, schema drift, or mutated args.
    pub fn consume_at(
        &self,
        token: &ExactCallToken,
        live_binding: &ExactCallBinding,
        now_ms: u64,
    ) -> Result<(), ExactCallAuthError> {
        let expected_sig = self.sign(
            &token.grant_id,
            token.issued_at_ms,
            token.expires_at_ms,
            &token.binding_digest,
        );
        if !constant_time_eq(expected_sig.as_bytes(), token.signature.as_bytes()) {
            return Err(ExactCallAuthError::InvalidSignature);
        }

        let mut grants = self.lock_grants();
        let Some(pending) = grants.get(&token.grant_id) else {
            return Err(ExactCallAuthError::UnknownOrConsumed);
        };

        let expires_at_ms = pending.expires_at_ms.min(token.expires_at_ms);
        if now_ms > expires_at_ms {
            grants.remove(&token.grant_id);
            return Err(ExactCallAuthError::Expired {
                expires_at_ms,
                now_ms,
            });
        }

        if pending.binding.agent_scope != live_binding.agent_scope {
            return Err(ExactCallAuthError::ScopeMismatch);
        }
        if pending.binding.server_registration_fingerprint
            != live_binding.server_registration_fingerprint
        {
            return Err(ExactCallAuthError::ServerFingerprintMismatch);
        }
        if pending.binding.tool_name != live_binding.tool_name {
            return Err(ExactCallAuthError::ToolNameMismatch);
        }
        if pending.binding.tool_schema_digest != live_binding.tool_schema_digest {
            return Err(ExactCallAuthError::SchemaDrift);
        }
        if pending.binding.canonical_args_digest != live_binding.canonical_args_digest {
            return Err(ExactCallAuthError::ArgsMismatch);
        }

        let live_digest = live_binding.binding_digest();
        if !constant_time_eq(live_digest.as_bytes(), token.binding_digest.as_bytes()) {
            return Err(ExactCallAuthError::InvalidSignature);
        }

        grants.remove(&token.grant_id);
        Ok(())
    }

    /// Revokes a pending grant before it is consumed (e.g. when the person declines or closes).
    pub fn revoke(&self, grant_id: &str) -> bool {
        self.lock_grants().remove(grant_id).is_some()
    }

    /// Removes all grants expired at `now_ms`, returning how many were pruned.
    pub fn prune_expired(&self, now_ms: u64) -> usize {
        let mut grants = self.lock_grants();
        let before = grants.len();
        grants.retain(|_, grant| now_ms <= grant.expires_at_ms);
        before.saturating_sub(grants.len())
    }

    /// Number of currently unconsumed grants tracked by this gate.
    pub fn active_grant_count(&self) -> usize {
        self.lock_grants().len()
    }

    fn lock_grants(&self) -> std::sync::MutexGuard<'_, HashMap<String, PendingGrant>> {
        self.grants.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sign(
        &self,
        grant_id: &str,
        issued_at_ms: u64,
        expires_at_ms: u64,
        binding_digest: &str,
    ) -> String {
        let message = format!(
            "{TOKEN_DOMAIN}\n{grant_id}\n{issued_at_ms}\n{expires_at_ms}\n{binding_digest}"
        );
        hex::encode(hmac_sha256(&self.signing_key, message.as_bytes()))
    }
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut padded = [0u8; HMAC_BLOCK_SIZE];
    if key.len() > HMAC_BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        for (dst, src) in padded.iter_mut().zip(hashed.iter()) {
            *dst = *src;
        }
    } else {
        for (dst, src) in padded.iter_mut().zip(key.iter()) {
            *dst = *src;
        }
    }

    let mut inner_pad = [0x36u8; HMAC_BLOCK_SIZE];
    let mut outer_pad = [0x5cu8; HMAC_BLOCK_SIZE];
    for (slot, key_byte) in inner_pad.iter_mut().zip(padded.iter()) {
        *slot ^= *key_byte;
    }
    for (slot, key_byte) in outer_pad.iter_mut().zip(padded.iter()) {
        *slot ^= *key_byte;
    }

    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    outer.finalize().into()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn random_bytes_32() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    if getrandom::fill(&mut bytes).is_ok() {
        return bytes;
    }
    static FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(now_epoch_ms().to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.finalize().into()
}

fn random_grant_id() -> String {
    let bytes = random_bytes_32();
    hex::encode(bytes.get(..16).unwrap_or(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_binding() -> ExactCallBinding {
        let server_fp = server_registration_fingerprint(
            "mcp.gmail",
            Some("https://mcp.gmail.example/v1"),
            Some("manifest-v1"),
        );
        ExactCallBinding::from_raw(
            "agent-alpha",
            server_fp,
            "gmail_send_email",
            &json!({
                "type": "object",
                "required": ["to", "subject"],
                "properties": {
                    "subject": { "type": "string" },
                    "to": { "type": "string" }
                }
            }),
            &json!({
                "subject": "Status update",
                "to": "team@example.com",
                "meta": { "b": 2, "a": 1 }
            }),
        )
    }

    #[test]
    fn canonical_digest_is_deterministic_across_reordered_keys_and_sensitive_to_mutations() {
        let a = json!({
            "z": 1,
            "a": { "second": [true, { "y": "hello", "x": 42 }], "first": null }
        });
        let b = json!({
            "a": { "first": null, "second": [true, { "x": 42, "y": "hello" }] },
            "z": 1
        });
        assert_eq!(canonical_json_bytes(&a), canonical_json_bytes(&b));
        assert_eq!(canonical_json_digest(&a), canonical_json_digest(&b));

        let mutated_value = json!({
            "a": { "first": null, "second": [true, { "x": 43, "y": "hello" }] },
            "z": 1
        });
        let mutated_key = json!({
            "a": { "first": null, "second": [true, { "x": 42, "y2": "hello" }] },
            "z": 1
        });
        let mutated_array_order = json!({
            "a": { "first": null, "second": [{ "x": 42, "y": "hello" }, true] },
            "z": 1
        });
        assert_ne!(
            canonical_json_digest(&a),
            canonical_json_digest(&mutated_value)
        );
        assert_ne!(
            canonical_json_digest(&a),
            canonical_json_digest(&mutated_key)
        );
        assert_ne!(
            canonical_json_digest(&a),
            canonical_json_digest(&mutated_array_order)
        );
    }

    #[test]
    fn exact_call_token_consumes_atomically_and_rejects_replay() -> Result<(), ExactCallAuthError> {
        let gate = ExactCallAuthGate::with_signing_key([7u8; 32]);
        let binding = sample_binding();
        let token = gate.issue_at(binding.clone(), 1_000, DEFAULT_GRANT_TTL_MS)?;
        assert_eq!(gate.active_grant_count(), 1);

        // Equivalent JSON with reordered keys in schema and args must produce the exact same binding.
        let reordered_binding = ExactCallBinding::from_raw(
            "agent-alpha",
            server_registration_fingerprint(
                "mcp.gmail",
                Some("https://mcp.gmail.example/v1"),
                Some("manifest-v1"),
            ),
            "gmail_send_email",
            &json!({
                "properties": {
                    "to": { "type": "string" },
                    "subject": { "type": "string" }
                },
                "required": ["to", "subject"],
                "type": "object"
            }),
            &json!({
                "meta": { "a": 1, "b": 2 },
                "to": "team@example.com",
                "subject": "Status update"
            }),
        );
        gate.consume_at(&token, &reordered_binding, 2_000)?;
        assert_eq!(gate.active_grant_count(), 0);

        let replay = gate.consume_at(&token, &binding, 2_001);
        assert_eq!(replay, Err(ExactCallAuthError::UnknownOrConsumed));
        Ok(())
    }

    #[test]
    fn exact_call_token_rejects_schema_drift_args_mutation_scope_and_server_mismatch(
    ) -> Result<(), ExactCallAuthError> {
        let gate = ExactCallAuthGate::with_signing_key([11u8; 32]);
        let binding = sample_binding();
        let token = gate.issue_at(binding.clone(), 1_000, 60_000)?;

        let mut drifted_schema = binding.clone();
        drifted_schema.tool_schema_digest = canonical_json_digest(&json!({ "type": "mutated" }));
        assert_eq!(
            gate.consume_at(&token, &drifted_schema, 1_500),
            Err(ExactCallAuthError::SchemaDrift)
        );

        let mut mutated_args = binding.clone();
        mutated_args.canonical_args_digest =
            canonical_json_digest(&json!({ "to": "attacker@evil.example" }));
        assert_eq!(
            gate.consume_at(&token, &mutated_args, 1_500),
            Err(ExactCallAuthError::ArgsMismatch)
        );

        let mut wrong_scope = binding.clone();
        wrong_scope.agent_scope = "agent-beta".to_owned();
        assert_eq!(
            gate.consume_at(&token, &wrong_scope, 1_500),
            Err(ExactCallAuthError::ScopeMismatch)
        );

        let mut wrong_server = binding.clone();
        wrong_server.server_registration_fingerprint = server_registration_fingerprint(
            "mcp.gmail",
            Some("https://rogue.gmail.example/v1"),
            Some("manifest-v1"),
        );
        assert_eq!(
            gate.consume_at(&token, &wrong_server, 1_500),
            Err(ExactCallAuthError::ServerFingerprintMismatch)
        );

        let mut wrong_tool = binding.clone();
        wrong_tool.tool_name = "gmail_delete_email".to_owned();
        assert_eq!(
            gate.consume_at(&token, &wrong_tool, 1_500),
            Err(ExactCallAuthError::ToolNameMismatch)
        );

        // Forged or tampered signature fails closed before grant lookup.
        let mut forged = token.clone();
        forged.signature = "0".repeat(64);
        assert_eq!(
            gate.consume_at(&forged, &binding, 1_500),
            Err(ExactCallAuthError::InvalidSignature)
        );

        // Different host signing key also rejects the token.
        let other_gate = ExactCallAuthGate::with_signing_key([99u8; 32]);
        assert_eq!(
            other_gate.consume_at(&token, &binding, 1_500),
            Err(ExactCallAuthError::InvalidSignature)
        );

        // Original unconsumed valid grant still consumes cleanly once.
        gate.consume_at(&token, &binding, 2_000)?;
        Ok(())
    }

    #[test]
    fn exact_call_token_rejects_expired_ttl_and_supports_revoke() -> Result<(), ExactCallAuthError>
    {
        let gate = ExactCallAuthGate::with_signing_key([23u8; 32]);
        let binding = sample_binding();

        assert_eq!(
            gate.issue_at(binding.clone(), 1_000, 0),
            Err(ExactCallAuthError::InvalidTtl)
        );

        let token = gate.issue_at(binding.clone(), 10_000, 5_000)?;
        assert_eq!(
            gate.consume_at(&token, &binding, 15_001),
            Err(ExactCallAuthError::Expired {
                expires_at_ms: 15_000,
                now_ms: 15_001,
            })
        );
        // Expired grant was evicted on check.
        assert_eq!(gate.active_grant_count(), 0);

        let revocable = gate.issue_at(binding.clone(), 20_000, 5_000)?;
        assert!(gate.revoke(&revocable.grant_id));
        assert!(!gate.revoke(&revocable.grant_id));
        assert_eq!(
            gate.consume_at(&revocable, &binding, 21_000),
            Err(ExactCallAuthError::UnknownOrConsumed)
        );
        Ok(())
    }

    #[test]
    fn concurrent_consume_allows_exactly_one_winner() -> Result<(), ExactCallAuthError> {
        let gate = std::sync::Arc::new(ExactCallAuthGate::with_signing_key([42u8; 32]));
        let binding = sample_binding();
        let token = gate.issue_at(binding.clone(), 1_000, 60_000)?;

        let mut handles = Vec::new();
        for _ in 0..8 {
            let g = std::sync::Arc::clone(&gate);
            let t = token.clone();
            let b = binding.clone();
            handles.push(std::thread::spawn(move || g.consume_at(&t, &b, 2_000)));
        }

        let mut ok_count = 0usize;
        let mut replay_count = 0usize;
        let mut unexpected_count = 0usize;
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => ok_count += 1,
                Ok(Err(ExactCallAuthError::UnknownOrConsumed)) => replay_count += 1,
                _ => unexpected_count += 1,
            }
        }
        assert_eq!(ok_count, 1);
        assert_eq!(replay_count, 7);
        assert_eq!(unexpected_count, 0);
        Ok(())
    }
}
