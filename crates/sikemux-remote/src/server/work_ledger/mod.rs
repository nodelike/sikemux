//! Canonical E2EE Work Ledger (`/v1/work-ledger`) typed HTTP client, trait seam,
//! and deterministic in-memory mock server for multi-teammate integration tests.
//! All network calls take an explicit `ServerContext` (zero Cloud fallbacks for org servers).

pub mod client;
pub mod mock;

pub use client::{
    append_event, create_item, get_item, list_events, list_items, update_item,
    HttpWorkLedgerClient, WorkLedgerApi, WorkLedgerClientError,
};
pub use mock::{MockWorkLedgerClient, MockWorkLedgerServer};
