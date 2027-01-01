//! E2EE person-scoped asks (`/v1/ask-inbox`) client, crypto envelope sealing/unsealing,
//! and 3-tier ghost-host sweeper. All network calls take an explicit `ServerContext`
//! (Wave 2 Track 2 multi-server isolation: zero Cloud fallbacks for org servers).

pub mod client;
pub mod crypto;
pub mod sweeper;
#[cfg(test)]
mod tests;

pub use client::{
    answer_cas, create_or_upsert, expire_cas, get, list, list_devices, list_devices_with_time,
    snooze_cas, transition, unsnooze_cas, upsert_keys, withdraw_cas, AskInboxClientError,
    AskInboxCreateOutcome, DeviceListWithTime,
};
pub use crypto::{
    ask_dek_wrap_context, open_ask_answer, open_ask_body, seal_ask_answer, seal_ask_body,
    seal_create_request, unwrap_dek_for_device, wrap_dek_for_recipients, AskDek,
    AskInboxAnswerPayload, AskInboxBodyPayload, AskInboxChoice, AskInboxLink, AskInboxRecipient,
    AskInboxScope, SealedAskBlob, ASK_INBOX_PAYLOAD_VERSION,
};
pub use sweeper::{
    evaluate_ghost_hosts, resolve_sweeper_now_ms, sweep_ghost_hosts_on, GhostHostClockSource,
    GhostHostDecision, GhostHostPlan, GhostHostSweepPolicy, GhostHostSweepReport, GhostHostTier,
};
