//! Host-key E2EE sealing and unsealing for the 72h offline A2A dead-drop mailbox.
//!
//! Uses the existing sender-authenticated X25519 + HKDF-SHA256 + AES-256-GCM primitive in
//! `vault::seal` (`seal_from`/`open_from`) so the relay/dead-drop server never sees plaintext
//! and cannot forge or substitute ciphertext across scopes, hosts, or messages.

use sikemux_accounts::peer::{
    DeadDropEnvelope, DeadDropPlaintext, PeerAgentMessage, PeerTicketV2,
    MAX_DEAD_DROP_CIPHERTEXT_BYTES, MAX_DEAD_DROP_TTL_SECS,
};

use super::vault::seal::{host_public, host_secret, open_from, seal_from};

pub const DEAD_DROP_ENVELOPE_VERSION: u8 = 1;

pub fn dead_drop_context(
    scope_id: &str,
    from_host: &str,
    to_host: &str,
    message_id: &str,
) -> String {
    format!("sikemux-a2a-deaddrop|v1|{scope_id}|{from_host}|{to_host}|{message_id}")
}

/// Seals a `(PeerTicketV2, PeerAgentMessage)` pair for `to_host_key` under this host's secret key.
/// Enforces the 64 KiB ciphertext ceiling and 72h max TTL.
pub fn seal_dead_drop(
    host: &iroh::SecretKey,
    to_host_key: &str,
    ticket: &PeerTicketV2,
    message: &PeerAgentMessage,
    now_ms: u64,
    ttl_secs: u64,
) -> Result<DeadDropEnvelope, String> {
    let from_host = host.public().to_string();
    if ticket.from != from_host {
        return Err("dead-drop ticket `from` does not match this host key".into());
    }
    if ticket.to != to_host_key {
        return Err("dead-drop ticket `to` does not match recipient host key".into());
    }
    let recipient = host_public(to_host_key)
        .ok_or_else(|| "invalid recipient host public key for dead-drop sealing".to_owned())?;
    let scope_id = ticket.scope_id().to_owned();
    let context = dead_drop_context(&scope_id, &from_host, to_host_key, &message.message_id);
    let plaintext = serde_json::to_vec(&DeadDropPlaintext {
        ticket: ticket.clone(),
        message: message.clone(),
    })
    .map_err(|error| format!("failed to serialize dead-drop plaintext: {error}"))?;
    let secret = host_secret(host);
    let ciphertext = seal_from(&plaintext, &secret, &recipient, &context)
        .ok_or_else(|| "failed to E2EE-seal dead-drop envelope".to_owned())?;
    if ciphertext.len() > MAX_DEAD_DROP_CIPHERTEXT_BYTES {
        return Err(format!(
            "dead-drop ciphertext ({} bytes) exceeds the {} byte limit",
            ciphertext.len(),
            MAX_DEAD_DROP_CIPHERTEXT_BYTES
        ));
    }
    let clamped_ttl_secs = ttl_secs.clamp(60, MAX_DEAD_DROP_TTL_SECS as u64);
    let expires_at_ms = now_ms.saturating_add(clamped_ttl_secs.saturating_mul(1000));
    Ok(DeadDropEnvelope {
        v: DEAD_DROP_ENVELOPE_VERSION,
        message_id: message.message_id.clone(),
        thread_id: message.thread_id.clone(),
        scope_id,
        from_host,
        to_host: to_host_key.to_owned(),
        created_at_ms: now_ms,
        expires_at_ms,
        ciphertext,
    })
}

/// Unseals a `DeadDropEnvelope` for this host and cryptographically verifies that:
/// 1. The ciphertext fits within the 64 KiB cap and has not expired.
/// 2. The envelope targets this host and was sealed by `envelope.from_host`.
/// 3. The decrypted `PeerTicketV2` and `PeerAgentMessage` match the envelope routing headers.
pub fn open_dead_drop(
    host: &iroh::SecretKey,
    envelope: &DeadDropEnvelope,
    now_ms: u64,
) -> Result<DeadDropPlaintext, String> {
    if envelope.v != DEAD_DROP_ENVELOPE_VERSION {
        return Err(format!(
            "unsupported dead-drop envelope version {}",
            envelope.v
        ));
    }
    if envelope.ciphertext.len() > MAX_DEAD_DROP_CIPHERTEXT_BYTES {
        return Err(format!(
            "dead-drop ciphertext ({} bytes) exceeds the {} byte limit",
            envelope.ciphertext.len(),
            MAX_DEAD_DROP_CIPHERTEXT_BYTES
        ));
    }
    if now_ms > envelope.expires_at_ms {
        return Err("dead-drop envelope expired".into());
    }
    let local_host = host.public().to_string();
    if envelope.to_host != local_host {
        return Err("dead-drop envelope is addressed to a different host".into());
    }
    let expected_sender = host_public(&envelope.from_host)
        .ok_or_else(|| "dead-drop envelope has invalid sender host key".to_owned())?;
    let context = dead_drop_context(
        &envelope.scope_id,
        &envelope.from_host,
        &envelope.to_host,
        &envelope.message_id,
    );
    let secret = host_secret(host);
    let (plain, actual_sender) = open_from(&envelope.ciphertext, &secret, &context)
        .ok_or_else(|| "failed to decrypt or authenticate dead-drop ciphertext".to_owned())?;
    if actual_sender != expected_sender {
        return Err("dead-drop ciphertext sender key does not match envelope fromHost".into());
    }
    let payload: DeadDropPlaintext = sikemux_base::json::from_slice(&plain)
        .map_err(|error| format!("corrupt dead-drop plaintext payload: {error}"))?;
    if payload.ticket.from != envelope.from_host
        || payload.ticket.to != local_host
        || payload.ticket.scope_id() != envelope.scope_id
        || payload.message.message_id != envelope.message_id
        || payload.message.thread_id != envelope.thread_id
    {
        return Err("dead-drop plaintext headers do not match envelope routing metadata".into());
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_accounts::peer::{ProjectBinding, CAP_A2A};

    fn sample_ticket(from: &str, to: &str) -> PeerTicketV2 {
        PeerTicketV2 {
            v: 2,
            key_id: "k1".into(),
            from_org: "org_a".into(),
            to_org: "org_a".into(),
            project_scope: Some("proj:01".into()),
            member: "usr_alice".into(),
            member_name: "Alice".into(),
            from: from.to_owned(),
            to: to.to_owned(),
            caps: vec![CAP_A2A.into()],
            revocation_epoch: 1,
            issued_at: 1_700_000_000,
            expires_at: 1_700_000_900,
            signature: "00".repeat(64),
        }
    }

    fn sample_message(body: String) -> PeerAgentMessage {
        PeerAgentMessage {
            message_id: "msg_01".into(),
            thread_id: "thr_01".into(),
            kind: sikemux_accounts::peer::PeerAgentMessageKind::Chat,
            reply_to: None,
            from_org: "org_a".into(),
            from_org_slug: Some("alpha".into()),
            from_member: "usr_alice".into(),
            from_member_name: "Alice".into(),
            from_agent: "Chief".into(),
            from_agent_cli: Some("claude".into()),
            to_agent: Some("Chief".into()),
            project: ProjectBinding::ProjectUid("proj:01".into()),
            project_name: Some("Launch".into()),
            body,
            work: None,
            hop: 1,
            turn: 1,
            max_hops: Some(2),
            max_turns: Some(6),
            created_at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn dead_drop_round_trip_and_tamper_checks() {
        let sender = iroh::SecretKey::from_bytes(&[11; 32]);
        let recipient = iroh::SecretKey::from_bytes(&[22; 32]);
        let bystander = iroh::SecretKey::from_bytes(&[33; 32]);
        let from = sender.public().to_string();
        let to = recipient.public().to_string();
        let ticket = sample_ticket(&from, &to);
        let msg = sample_message("Can your team confirm the API payload shape?".into());
        let now_ms = 1_700_000_000_000;

        let envelope = seal_dead_drop(&sender, &to, &ticket, &msg, now_ms, 3600)
            .expect("dead-drop should seal");
        assert!(envelope.ciphertext.len() <= MAX_DEAD_DROP_CIPHERTEXT_BYTES);

        let opened =
            open_dead_drop(&recipient, &envelope, now_ms + 10_000).expect("recipient should open");
        assert_eq!(opened.ticket, ticket);
        assert_eq!(opened.message, msg);

        // Wrong recipient cannot open.
        assert!(open_dead_drop(&bystander, &envelope, now_ms + 10_000).is_err());

        // Expired envelope is rejected.
        assert!(open_dead_drop(&recipient, &envelope, envelope.expires_at_ms + 1).is_err());

        // Tampered ciphertext is rejected.
        let mut tampered = envelope.clone();
        tampered.ciphertext.replace_range(0..4, "AAAA");
        assert!(open_dead_drop(&recipient, &tampered, now_ms + 10_000).is_err());

        // Swapped scope_id breaks AEAD/HKDF context binding.
        let mut wrong_scope = envelope.clone();
        wrong_scope.scope_id = "org_other".into();
        assert!(open_dead_drop(&recipient, &wrong_scope, now_ms + 10_000).is_err());

        // Forged sender: bystander seals claiming to be `sender`.
        let forged_ticket = sample_ticket(&bystander.public().to_string(), &to);
        let mut forged = seal_dead_drop(&bystander, &to, &forged_ticket, &msg, now_ms, 3600)
            .expect("bystander seal");
        forged.from_host = from;
        assert!(open_dead_drop(&recipient, &forged, now_ms + 10_000).is_err());
    }

    #[test]
    fn dead_drop_rejects_oversized_payload_over_64kib() {
        let sender = iroh::SecretKey::from_bytes(&[12; 32]);
        let recipient = iroh::SecretKey::from_bytes(&[23; 32]);
        let from = sender.public().to_string();
        let to = recipient.public().to_string();
        let ticket = sample_ticket(&from, &to);
        let huge = sample_message("x".repeat(55 * 1024));
        let err = seal_dead_drop(&sender, &to, &ticket, &huge, 1_700_000_000_000, 3600)
            .expect_err("payload producing >64 KiB base64 ciphertext must be rejected");
        assert!(err.contains("exceeds"), "got: {err}");
    }

    #[test]
    fn shared_golden_vector_dead_drop_envelope() {
        use sikemux_accounts::peer::{check_v2, ExpectedV2};
        use sikemux_corekit::join::TrustedKeys;

        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../server/protocol/vectors/org-share-keys.json"
        ));
        let vec: serde_json::Value =
            serde_json::from_str(raw).expect("parse shared org-share-keys.json");

        let decode32 = |s: &str| -> [u8; 32] { hex::decode(s).unwrap().try_into().unwrap() };
        let sender = iroh::SecretKey::from_bytes(&decode32(
            vec["hosts"]["sender"]["testFixtureEd25519SeedHex"]
                .as_str()
                .unwrap(),
        ));
        let recipient = iroh::SecretKey::from_bytes(&decode32(
            vec["hosts"]["recipient"]["testFixtureEd25519SeedHex"]
                .as_str()
                .unwrap(),
        ));
        let untrusted = iroh::SecretKey::from_bytes(&decode32(
            vec["hosts"]["untrusted"]["testFixtureEd25519SeedHex"]
                .as_str()
                .unwrap(),
        ));
        assert_eq!(
            sender.public().to_string(),
            vec["hosts"]["sender"]["ed25519PublicKeyHex"]
                .as_str()
                .unwrap()
        );
        assert_eq!(
            recipient.public().to_string(),
            vec["hosts"]["recipient"]["ed25519PublicKeyHex"]
                .as_str()
                .unwrap()
        );

        let dd = &vec["deadDropEnvelope"];
        let envelope: DeadDropEnvelope =
            serde_json::from_value(dd["envelope"].clone()).expect("parse DeadDropEnvelope");
        assert_eq!(
            dead_drop_context(
                &envelope.scope_id,
                &envelope.from_host,
                &envelope.to_host,
                &envelope.message_id
            ),
            dd["context"].as_str().unwrap()
        );

        let valid_now_ms = dd["validNowMs"].as_u64().unwrap();
        let expired_now_ms = dd["expiredNowMs"].as_u64().unwrap();
        let opened = open_dead_drop(&recipient, &envelope, valid_now_ms)
            .expect("recipient opens shared golden dead-drop envelope");

        let mut keys = TrustedKeys::default();
        keys.insert(
            vec["ticketSigner"]["keyId"].as_str().unwrap(),
            decode32(vec["ticketSigner"]["publicKeyHex"].as_str().unwrap()),
        );
        assert_eq!(
            check_v2(
                &opened.ticket,
                &keys,
                &ExpectedV2 {
                    from: &envelope.from_host,
                    to: &envelope.to_host,
                    now: (valid_now_ms / 1000) as i64,
                    min_revocation_epoch: 2,
                    offline_grace_secs: 0,
                }
            ),
            Ok(())
        );
        assert_eq!(opened.message.message_id, envelope.message_id);

        // Negative: expired, wrong recipient, tampered scope, forged sender.
        assert!(open_dead_drop(&recipient, &envelope, expired_now_ms).is_err());
        assert!(open_dead_drop(&untrusted, &envelope, valid_now_ms).is_err());
        let mut wrong_scope = envelope.clone();
        wrong_scope.scope_id = "org_other".into();
        assert!(open_dead_drop(&recipient, &wrong_scope, valid_now_ms).is_err());
        let mut forged_sender = envelope;
        forged_sender.from_host = untrusted.public().to_string();
        assert!(open_dead_drop(&recipient, &forged_sender, valid_now_ms).is_err());
    }
}
