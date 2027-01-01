//! Ed25519 request signing for Org Shed calls to the Enterprise API (`authenticateShedCaller`).
//!
//! Canonical signing payload:
//! `{METHOD}|{normalizedPath}|{timestampSecs}|{sha256Hex(rawBody)}`
//! with headers:
//! - `x-sikemux-principal: shed:<shedId>`
//! - `x-sikemux-timestamp: <unixSeconds>`
//! - `x-sikemux-signature: <base64url-no-pad Ed25519 signature>`

use std::fs;
use std::path::Path;

pub use aws_lc_rs::signature::Ed25519KeyPair;
use aws_lc_rs::signature::{KeyPair, UnparsedPublicKey, ED25519};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Signed HTTP headers required by EE `authenticateShedCaller`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShedAuthHeaders {
    pub principal: String,
    pub timestamp: String,
    pub signature: String,
}

/// Normalizes a request path to match EE `normalizePath` (strip trailing slash except `/`).
pub fn normalize_shed_request_path(raw_path: &str) -> String {
    sikemux_accounts::shed::normalize_shed_request_path(raw_path)
}

/// Builds the exact canonical message verified by EE `authenticateShedCaller`:
/// `{METHOD}|{normalizedPath}|{timestampSecs}|{sha256Hex(rawBody)}`.
pub fn canonical_shed_request_message(
    method: &str,
    path: &str,
    timestamp_secs: u64,
    raw_body: &[u8],
) -> String {
    let body_hash = hex::encode(Sha256::digest(raw_body));
    sikemux_accounts::shed::shed_request_signature_message(
        method,
        path,
        timestamp_secs as i64,
        &body_hash,
    )
}

/// Decodes a 32-byte Ed25519 private seed from hex, base64url, or standard base64
/// (also accepting a 64-byte seed+pubkey blob by taking its leading 32-byte seed).
pub fn decode_ed25519_seed(raw: &str) -> Result<[u8; 32], String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Ed25519 shed private key is empty".to_owned());
    }
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes = hex::decode(trimmed)
            .map_err(|error| format!("invalid hex Ed25519 shed key: {error}"))?;
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&bytes);
        return Ok(seed);
    }
    for engine in [&URL_SAFE_NO_PAD, &URL_SAFE, &STANDARD_NO_PAD, &STANDARD] {
        if let Ok(bytes) = engine.decode(trimmed) {
            if bytes.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&bytes);
                return Ok(seed);
            }
            if let Some(prefix) = bytes.get(..32).filter(|_| bytes.len() == 64) {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(prefix);
                return Ok(seed);
            }
        }
    }
    Err("Ed25519 shed private key must be a 32-byte hex/base64/base64url seed or PKCS#8 PEM".into())
}

fn decode_pem_der(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    if !trimmed.contains("-----BEGIN ") {
        return None;
    }
    let body: String = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    STANDARD
        .decode(body.as_bytes())
        .or_else(|_| STANDARD_NO_PAD.decode(body.as_bytes()))
        .ok()
}

/// Parses an Ed25519 signing keypair from a 32-byte seed (hex/base64/base64url) or PKCS#8 PEM.
pub fn parse_ed25519_keypair(raw: &str) -> Result<Ed25519KeyPair, String> {
    if let Some(der) = decode_pem_der(raw) {
        return Ed25519KeyPair::from_pkcs8(&der)
            .or_else(|_| Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der))
            .map_err(|_| "invalid PKCS#8 Ed25519 shed private key".to_owned());
    }
    let seed = decode_ed25519_seed(raw)?;
    Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|_| "invalid Ed25519 shed private key seed".to_owned())
}

/// Loads an Ed25519 signing keypair from disk (raw 32-byte seed, raw 64-byte keypair,
/// PKCS#8 DER/PEM, or text-encoded hex/base64/base64url seed).
pub fn load_ed25519_keypair_from_file(path: &Path) -> Result<Ed25519KeyPair, String> {
    let bytes = fs::read(path)
        .map_err(|error| format!("could not read shed key file {}: {error}", path.display()))?;
    if bytes.len() == 32 {
        return Ed25519KeyPair::from_seed_unchecked(&bytes)
            .map_err(|_| format!("invalid raw 32-byte Ed25519 key in {}", path.display()));
    }
    if let Some(prefix) = bytes.get(..32).filter(|_| bytes.len() == 64) {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if let Ok(kp) = parse_ed25519_keypair(text) {
                return Ok(kp);
            }
        }
        return Ed25519KeyPair::from_seed_unchecked(prefix)
            .map_err(|_| format!("invalid raw 64-byte Ed25519 key in {}", path.display()));
    }
    if let Ok(text) = std::str::from_utf8(&bytes) {
        if let Ok(kp) = parse_ed25519_keypair(text) {
            return Ok(kp);
        }
    }
    Ed25519KeyPair::from_pkcs8(&bytes)
        .or_else(|_| Ed25519KeyPair::from_pkcs8_maybe_unchecked(&bytes))
        .map_err(|_| {
            format!(
                "unrecognized Ed25519 shed private key in {}",
                path.display()
            )
        })
}

/// Parses `SIKEMUX_SHED_TICKET` into the JSON object expected in `body.shedTicket`.
/// Accepts raw JSON objects or base64/base64url-encoded JSON objects.
pub fn parse_shed_ticket_json(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("shed ticket is empty".to_owned());
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if value.is_object() {
            return Ok(value);
        }
        return Err("shed ticket must be a JSON object".to_owned());
    }
    for engine in [&URL_SAFE_NO_PAD, &URL_SAFE, &STANDARD_NO_PAD, &STANDARD] {
        if let Ok(decoded) = engine.decode(trimmed) {
            if let Ok(value) = serde_json::from_slice::<Value>(&decoded) {
                if value.is_object() {
                    return Ok(value);
                }
            }
        }
    }
    Err("shed ticket must be a JSON object or base64/base64url-encoded JSON object".to_owned())
}

/// Signs an HTTP request for EE `authenticateShedCaller` using an Ed25519 keypair.
pub fn sign_shed_request_with_keypair(
    shed_id: &str,
    keypair: &Ed25519KeyPair,
    method: &str,
    path: &str,
    timestamp_secs: u64,
    raw_body: &[u8],
) -> Result<ShedAuthHeaders, String> {
    let shed_id = shed_id.trim();
    if shed_id.is_empty()
        || shed_id
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("shed id is missing or contains invalid characters".to_owned());
    }
    let message = canonical_shed_request_message(method, path, timestamp_secs, raw_body);
    let sig = keypair.sign(message.as_bytes());
    Ok(ShedAuthHeaders {
        principal: format!("shed:{shed_id}"),
        timestamp: timestamp_secs.to_string(),
        signature: URL_SAFE_NO_PAD.encode(sig.as_ref()),
    })
}

/// Signs an HTTP request for EE `authenticateShedCaller` from a 32-byte Ed25519 seed.
pub fn sign_shed_request(
    shed_id: &str,
    seed: &[u8; 32],
    method: &str,
    path: &str,
    timestamp_secs: u64,
    raw_body: &[u8],
) -> Result<ShedAuthHeaders, String> {
    let keypair = Ed25519KeyPair::from_seed_unchecked(seed)
        .map_err(|_| "invalid Ed25519 shed private key seed".to_owned())?;
    sign_shed_request_with_keypair(shed_id, &keypair, method, path, timestamp_secs, raw_body)
}

/// Returns the 32-byte raw Ed25519 public key for a keypair.
pub fn public_key_bytes(keypair: &Ed25519KeyPair) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(keypair.public_key().as_ref());
    out
}

/// Verifies a base64url-encoded Ed25519 Shed signature against the canonical message.
pub fn verify_shed_signature(
    public_key: &[u8; 32],
    canonical_message: &str,
    signature_b64url: &str,
) -> bool {
    let Ok(sig_bytes) = URL_SAFE_NO_PAD
        .decode(signature_b64url.trim())
        .or_else(|_| URL_SAFE.decode(signature_b64url.trim()))
    else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(canonical_message.as_bytes(), &sig_bytes)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_message_and_ed25519_signature_match_ee_contract() {
        let seed = [0x42u8; 32];
        let keypair = Ed25519KeyPair::from_seed_unchecked(&seed).expect("keypair");
        let pubkey = public_key_bytes(&keypair);

        let body = br#"{"deliveryPath":"shed","shedTicket":{"v":1,"shedId":"shed-eu-1"}}"#;
        let ts = 1_760_000_123u64;
        let path = "/ee/v1/orgs/org-1/projects/proj-2/git-token/";

        let headers =
            sign_shed_request("shed-eu-1", &seed, "post", path, ts, body).expect("sign request");

        assert_eq!(headers.principal, "shed:shed-eu-1");
        assert_eq!(headers.timestamp, "1760000123");
        assert!(
            !headers.signature.contains('='),
            "signature must be unpadded base64url"
        );

        let expected_canonical = format!(
            "POST|/ee/v1/orgs/org-1/projects/proj-2/git-token|1760000123|{}",
            hex::encode(Sha256::digest(body))
        );
        assert_eq!(
            canonical_shed_request_message("post", path, ts, body),
            expected_canonical
        );
        assert!(verify_shed_signature(
            &pubkey,
            &expected_canonical,
            &headers.signature
        ));
        // Tampered body must fail verification.
        let tampered = canonical_shed_request_message("POST", path, ts, b"{}");
        assert!(!verify_shed_signature(
            &pubkey,
            &tampered,
            &headers.signature
        ));
    }

    #[test]
    fn decodes_hex_and_base64url_seeds_and_parses_raw_or_encoded_shed_ticket() {
        let seed = [0x19u8; 32];
        assert_eq!(decode_ed25519_seed(&hex::encode(seed)), Ok(seed));
        assert_eq!(decode_ed25519_seed(&URL_SAFE_NO_PAD.encode(seed)), Ok(seed));

        let ticket = json!({
            "v": 1,
            "ticketId": "tkt-1",
            "shedId": "shed-eu-1",
            "orgId": "org-1",
            "projectId": "proj-2",
            "signature": "sig-abc"
        });
        let raw_json = serde_json::to_string(&ticket).unwrap();
        assert_eq!(parse_shed_ticket_json(&raw_json), Ok(ticket.clone()));

        let encoded = URL_SAFE_NO_PAD.encode(raw_json.as_bytes());
        assert_eq!(parse_shed_ticket_json(&encoded), Ok(ticket));

        assert!(parse_shed_ticket_json("\"just-a-string\"").is_err());
        assert!(parse_shed_ticket_json("not-json").is_err());
    }

    #[test]
    fn shared_golden_vector_shed_ticket_v1_in_shed_auth() {
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../server/protocol/vectors/shed-ticket-v1.json"
        ));
        let vec: Value = serde_json::from_str(raw).expect("parse shared shed-ticket-v1.json");

        // 1. Verify production parse_shed_ticket_json accepts both raw JSON and base64url ticket.
        let ticket_val = &vec["validTicket"]["ticket"];
        let ticket_raw = serde_json::to_string(ticket_val).expect("serialize ticket");
        assert_eq!(parse_shed_ticket_json(&ticket_raw), Ok(ticket_val.clone()));
        let ticket_b64 = URL_SAFE_NO_PAD.encode(ticket_raw.as_bytes());
        assert_eq!(parse_shed_ticket_json(&ticket_b64), Ok(ticket_val.clone()));

        // 2. Verify production canonical_shed_request_message, sign_shed_request, and
        //    verify_shed_signature against both standard and whitespace/trailing-slash cases.
        for key in ["requestSignature", "requestSignatureNormalized"] {
            let tc = &vec[key];
            let seed = decode_ed25519_seed(tc["testFixtureSeedHex"].as_str().unwrap())
                .expect("decode seed");
            let pubkey: [u8; 32] = hex::decode(tc["publicKeyHex"].as_str().unwrap())
                .expect("decode pubkey")
                .try_into()
                .expect("32-byte pubkey");
            let method = tc["method"].as_str().unwrap();
            let path = tc["path"].as_str().unwrap();
            let ts = tc["timestampSecs"].as_u64().unwrap();
            let body = tc["rawBodyUtf8"].as_str().unwrap().as_bytes();
            let expected_msg = tc["canonicalMessage"].as_str().unwrap();
            let expected_sig = tc["signatureBase64Url"].as_str().unwrap();

            let msg = canonical_shed_request_message(method, path, ts, body);
            assert_eq!(msg, expected_msg, "{key} canonical message drifted");

            let headers =
                sign_shed_request("shed-golden-01", &seed, method, path, ts, body).expect("sign");
            assert_eq!(headers.principal, "shed:shed-golden-01");
            assert_eq!(headers.timestamp, ts.to_string());
            assert_eq!(headers.signature, expected_sig, "{key} signature drifted");
            assert!(verify_shed_signature(&pubkey, &msg, &headers.signature));
            assert!(!verify_shed_signature(
                &pubkey,
                &format!("{msg}|tampered"),
                &headers.signature
            ));
        }
    }
}
