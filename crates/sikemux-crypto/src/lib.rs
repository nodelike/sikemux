//! Sealing and key wrapping for hosts and phones, and the cloud state's keys (decision 1286).
//!
//! The cloud state has three layers. The account root key ([`keybag`]) opens the person's identity
//! and personal key ([`identity`]); an identity opens a scope's epoch keys ([`epoch`]); a personal
//! or epoch key opens each object's own key ([`object`]). The vault's key is in none of them: it
//! stays on hosts.

mod aead;
pub mod asset;
pub mod base32;
pub mod epoch;
pub mod hook_seal;
pub mod identity;
pub mod keybag;
pub mod object;
pub mod pq;
mod secret;
#[cfg(test)]
mod vectors;
pub mod work_ledger;
pub mod wrap;

pub use aead::{open_bound, open_bytes, random_key, seal_bound, seal_bytes, Key, KEY_LEN};
