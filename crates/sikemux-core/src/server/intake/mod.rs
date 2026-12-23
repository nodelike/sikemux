//! Global Thought Dump & Intelligent Agentic Routing core engine (Phase 1).
//!
//! Coordinates the cached metadata-only routing directory (`directory`), stateless hybrid
//! two-stage router + per-org segment scrubber + security guards (`router`), and `GraceHold` /
//! `MovePayload` retraction receipts (`receipts`).

pub(crate) mod directory;
pub(crate) mod receipts;
pub(crate) mod router;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use sikemux_process::clock::epoch_ms;
use sikemux_view::intake::{
    ThoughtDelivery, ThoughtDispatchState, ThoughtDumpRequest, ThoughtReceiptActionRequest,
    ThoughtReceiptView, ThoughtSource,
};

use self::directory::RoutingDirectoryCache;
use self::receipts::{handle_receipt_action, schedule_grace_flush, ReceiptRecord, ReceiptStore};
use self::router::{
    route_thought, NonOrgProviderBackend, ThoughtEnvelope, CLOUD_STAGE1_TIMEOUT,
    LOCAL_CONNECT_TIMEOUT, LOCAL_STAGE1_TIMEOUT,
};
use crate::server::access::Peer;
use crate::server::parts::Parts;
use crate::server::{Core, CoreResult};

pub(crate) struct Intake {
    pub(crate) directory: RoutingDirectoryCache,
    pub(crate) receipts: ReceiptStore,
    http_local: OnceLock<reqwest::Client>,
    http_cloud: OnceLock<reqwest::Client>,
}

impl Default for Intake {
    fn default() -> Self {
        Self::new()
    }
}

impl Intake {
    pub(crate) fn new() -> Self {
        Self {
            directory: RoutingDirectoryCache::default(),
            receipts: ReceiptStore::default(),
            http_local: OnceLock::new(),
            http_cloud: OnceLock::new(),
        }
    }

    /// Lazily constructs the tight-timeout local Stage 1 HTTP client (`500ms` connect, `2s`
    /// total) so offline/cold local providers fail over quickly without initializing rustls on
    /// `Core::new()` or offline unit tests.
    pub(crate) fn http_local(&self) -> &reqwest::Client {
        self.http_local.get_or_init(|| {
            let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
            reqwest::Client::builder()
                .connect_timeout(LOCAL_CONNECT_TIMEOUT)
                .timeout(LOCAL_STAGE1_TIMEOUT)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
    }

    /// Lazily constructs the personal cloud Stage 1 HTTP client (`10s` timeout) on first
    /// outbound request.
    pub(crate) fn http_cloud(&self) -> &reqwest::Client {
        self.http_cloud.get_or_init(|| {
            let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
            reqwest::Client::builder()
                .timeout(CLOUD_STAGE1_TIMEOUT)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
    }
}

impl super::part::Part for Intake {}

/// Routes a thought dump through Stage 0/Stage 1 + security guards, registers `GraceHold`
/// timers for high-confidence Internal parts, and returns a unified `ThoughtReceiptView`.
pub(crate) async fn thought_dump(
    core: &Arc<Core>,
    peer: &Peer,
    request: ThoughtDumpRequest,
) -> CoreResult<ThoughtReceiptView> {
    let now_ms = epoch_ms();
    let envelope = ThoughtEnvelope::from_request(request, now_ms);

    // Idempotent replay check across offline sync and Org Shed reconnects.
    if let Some(existing) = core.intake().receipts.existing_for_dump(&envelope.dump_id) {
        return Ok(existing);
    }

    let directory = core.intake().directory.snapshot_from_core(core);
    let backend = NonOrgProviderBackend::new(core.clone());
    let outcome = route_thought(&envelope, &directory, core.space().taint(), Some(&backend)).await;

    let has_grace = outcome
        .parts
        .iter()
        .any(|part| part.state == ThoughtDispatchState::GraceHold);

    let receipt_id = format!("rcpt-{}", uuid::Uuid::new_v4().simple());
    let view = ThoughtReceiptView {
        receipt_id: receipt_id.clone(),
        dump_id: envelope.dump_id,
        source: envelope.source,
        created_at: now_ms,
        routing_ms: outcome.routing_ms,
        provider_used: outcome.provider_used,
        parts: outcome.parts,
    };

    let stored = core.intake().receipts.insert(ReceiptRecord {
        view,
        delivery: envelope.delivery,
        attachments: envelope.attachments,
        payloads: HashMap::new(),
    });

    if has_grace {
        schedule_grace_flush(core.clone(), peer.clone(), receipt_id);
    }

    Ok(stored)
}

/// Applies `undo`, `move`, `sendNow`, or `confirmChip` to an existing thought receipt.
pub(crate) async fn thought_receipt_action(
    core: &Arc<Core>,
    peer: &Peer,
    request: ThoughtReceiptActionRequest,
) -> CoreResult<ThoughtReceiptView> {
    handle_receipt_action(core, peer, request).await
}

/// Integration hook for Track 3's Offline Voice Inbox (`source = VoiceNote`).
#[allow(dead_code)]
pub(crate) async fn route_voice_note(
    core: &Arc<Core>,
    peer: &Peer,
    dump_id: String,
    transcript: String,
    offline_captured_at: u64,
    active_space_id: Option<String>,
    active_project: Option<String>,
) -> CoreResult<ThoughtReceiptView> {
    thought_dump(
        core,
        peer,
        ThoughtDumpRequest {
            dump_id: Some(dump_id),
            raw_text: transcript,
            source: ThoughtSource::VoiceNote,
            attachments: Vec::new(),
            active_space_id,
            active_project,
            active_work_id: None,
            focus_locked: false,
            offline_captured_at: Some(offline_captured_at),
            read_untrusted: false,
            delivery: ThoughtDelivery::Steer,
        },
    )
    .await
}
