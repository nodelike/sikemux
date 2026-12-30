//! Canonical Shed access ticket v1 and Shed PoP / request signature verification,
//! shared with `server/protocol/src/shed-ticket.ts` and `sikemux-ee`.

use aws_lc_rs::signature::{UnparsedPublicKey, ED25519};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const SHED_TICKET_PAYLOAD_PREFIX: &str = "sikemux-shed-ticket|v1|";
pub const SHED_POP_SKEW_SECS: i64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShedAccessTicketClaims {
    pub org_id: String,
    pub shed_id: String,
    pub member_id: String,
    pub member_display_name: String,
    pub role: String,
    pub allowed_spaces: Vec<String>,
    pub scopes: Vec<String>,
    pub client_public_key: String,
    pub revocation_epoch: u64,
    pub issued_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShedAccessTicket {
    #[serde(flatten)]
    pub claims: ShedAccessTicketClaims,
    pub sig: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedShedTicket<'a> {
    pub org_id: &'a str,
    pub shed_id: &'a str,
    pub min_revocation_epoch: u64,
    pub now_secs: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShedTicketRefusal {
    InvalidCrypto,
    CrossOrgForbidden,
    ShedMismatch,
    TicketRevoked,
    TicketExpired,
}

impl ShedTicketRefusal {
    pub fn as_code(self) -> &'static str {
        match self {
            Self::InvalidCrypto => "invalid_crypto",
            Self::CrossOrgForbidden => "cross_org_forbidden",
            Self::ShedMismatch => "shed_mismatch",
            Self::TicketRevoked => "ticket_revoked",
            Self::TicketExpired => "ticket_expired",
        }
    }
}

/// Exact canonical 11-key sorted JSON payload prefixed with `sikemux-shed-ticket|v1|`.
pub fn canonical_shed_ticket_payload(claims: &ShedAccessTicketClaims) -> String {
    let payload = json!({
        "allowedSpaces": claims.allowed_spaces,
        "clientPublicKey": claims.client_public_key,
        "expiresAt": claims.expires_at,
        "issuedAt": claims.issued_at,
        "memberDisplayName": claims.member_display_name,
        "memberId": claims.member_id,
        "orgId": claims.org_id,
        "revocationEpoch": claims.revocation_epoch,
        "role": claims.role,
        "scopes": claims.scopes,
        "shedId": claims.shed_id,
    });
    format!("{SHED_TICKET_PAYLOAD_PREFIX}{payload}")
}

pub fn shed_enroll_pop_message(
    org_id: &str,
    token_hash_hex: &str,
    timestamp_secs: i64,
    public_key_encoded: &str,
) -> String {
    format!("enroll|{org_id}|{token_hash_hex}|{timestamp_secs}|{public_key_encoded}")
}

/// Normalizes a request path to match EE `normalizePath` (strip trailing slash except `/`).
pub fn normalize_shed_request_path(raw_path: &str) -> String {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_owned();
    }
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() {
        "/".to_owned()
    } else if stripped.starts_with('/') {
        stripped.to_owned()
    } else {
        format!("/{stripped}")
    }
}

pub fn shed_request_signature_message(
    method: &str,
    path: &str,
    timestamp_secs: i64,
    body_sha256_hex: &str,
) -> String {
    format!(
        "{}|{}|{}|{}",
        method.trim().to_ascii_uppercase(),
        normalize_shed_request_path(path),
        timestamp_secs,
        body_sha256_hex
    )
}

pub fn verify_shed_message(message: &str, sig_base64url: &str, public_key: &[u8; 32]) -> bool {
    let Ok(sig_bytes) = URL_SAFE_NO_PAD.decode(sig_base64url.as_bytes()) else {
        return false;
    };
    if sig_bytes.len() != 64 {
        return false;
    }
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(message.as_bytes(), &sig_bytes)
        .is_ok()
}

pub fn verify_shed_access_ticket(
    ticket: &ShedAccessTicket,
    expected: &ExpectedShedTicket<'_>,
    issuer_public_key: &[u8; 32],
) -> Result<(), ShedTicketRefusal> {
    let payload = canonical_shed_ticket_payload(&ticket.claims);
    if !verify_shed_message(&payload, &ticket.sig, issuer_public_key) {
        return Err(ShedTicketRefusal::InvalidCrypto);
    }
    if ticket.claims.org_id != expected.org_id {
        return Err(ShedTicketRefusal::CrossOrgForbidden);
    }
    if ticket.claims.shed_id != expected.shed_id {
        return Err(ShedTicketRefusal::ShedMismatch);
    }
    if ticket.claims.revocation_epoch < expected.min_revocation_epoch {
        return Err(ShedTicketRefusal::TicketRevoked);
    }
    if ticket.claims.expires_at <= expected.now_secs {
        return Err(ShedTicketRefusal::TicketExpired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct VectorFile {
        issuer_key: IssuerKey,
        valid_ticket: ValidTicketCase,
        enroll_pop: EnrollPopCase,
        request_signature: RequestSigCase,
        request_signature_normalized: RequestSigCase,
        negative_cases: Vec<NegativeCase>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct IssuerKey {
        public_key_hex: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ExpectedJson {
        org_id: String,
        shed_id: String,
        min_revocation_epoch: u64,
        now_secs: i64,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ValidTicketCase {
        ticket: ShedAccessTicket,
        canonical_payload: String,
        canonical_payload_hex: String,
        expected: ExpectedJson,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct EnrollPopCase {
        public_key_hex: String,
        public_key_base64_url: String,
        org_id: String,
        token_hash_hex: String,
        timestamp_secs: i64,
        canonical_message: String,
        signature_base64_url: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RequestSigCase {
        public_key_hex: String,
        method: String,
        path: String,
        timestamp_secs: i64,
        body_sha256_hex: String,
        canonical_message: String,
        signature_base64_url: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct NegativeCase {
        name: String,
        ticket: ShedAccessTicket,
        expected: ExpectedJson,
        expected_code: String,
    }

    fn decode_pub(hex_str: &str) -> [u8; 32] {
        hex::decode(hex_str)
            .expect("valid hex")
            .try_into()
            .expect("32-byte key")
    }

    #[test]
    fn shared_golden_vector_shed_ticket_v1() {
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../server/protocol/vectors/shed-ticket-v1.json"
        ));
        let vec: VectorFile = serde_json::from_str(raw).expect("parse shed-ticket-v1.json");
        let issuer_pub = decode_pub(&vec.issuer_key.public_key_hex);

        let payload = canonical_shed_ticket_payload(&vec.valid_ticket.ticket.claims);
        assert_eq!(payload, vec.valid_ticket.canonical_payload);
        assert_eq!(
            hex::encode(payload.as_bytes()),
            vec.valid_ticket.canonical_payload_hex
        );

        let expected = ExpectedShedTicket {
            org_id: &vec.valid_ticket.expected.org_id,
            shed_id: &vec.valid_ticket.expected.shed_id,
            min_revocation_epoch: vec.valid_ticket.expected.min_revocation_epoch,
            now_secs: vec.valid_ticket.expected.now_secs,
        };
        assert_eq!(
            verify_shed_access_ticket(&vec.valid_ticket.ticket, &expected, &issuer_pub),
            Ok(())
        );

        // Enroll PoP parity
        let enroll_msg = shed_enroll_pop_message(
            &vec.enroll_pop.org_id,
            &vec.enroll_pop.token_hash_hex,
            vec.enroll_pop.timestamp_secs,
            &vec.enroll_pop.public_key_base64_url,
        );
        assert_eq!(enroll_msg, vec.enroll_pop.canonical_message);
        let enroll_pub = decode_pub(&vec.enroll_pop.public_key_hex);
        assert!(verify_shed_message(
            &enroll_msg,
            &vec.enroll_pop.signature_base64_url,
            &enroll_pub
        ));

        // Signed request parity (standard + whitespace/trailing-slash normalized)
        for req_case in [&vec.request_signature, &vec.request_signature_normalized] {
            let req_msg = shed_request_signature_message(
                &req_case.method,
                &req_case.path,
                req_case.timestamp_secs,
                &req_case.body_sha256_hex,
            );
            assert_eq!(req_msg, req_case.canonical_message);
            let req_pub = decode_pub(&req_case.public_key_hex);
            assert!(verify_shed_message(
                &req_msg,
                &req_case.signature_base64_url,
                &req_pub
            ));
            assert!(!verify_shed_message(
                &format!("{req_msg}|tampered"),
                &req_case.signature_base64_url,
                &req_pub
            ));
        }

        // Negative cases
        for tc in &vec.negative_cases {
            let exp = ExpectedShedTicket {
                org_id: &tc.expected.org_id,
                shed_id: &tc.expected.shed_id,
                min_revocation_epoch: tc.expected.min_revocation_epoch,
                now_secs: tc.expected.now_secs,
            };
            let err = verify_shed_access_ticket(&tc.ticket, &exp, &issuer_pub)
                .expect_err(&format!("expected failure for {}", tc.name));
            assert_eq!(err.as_code(), tc.expected_code, "case {}", tc.name);
        }
    }
}
