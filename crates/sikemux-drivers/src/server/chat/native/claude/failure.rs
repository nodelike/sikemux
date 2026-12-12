//! What Claude Code writes in place of an answer when a turn cannot run: a
//! message from its `<synthetic>` model asking for a sign-in or saying the
//! account is out of usage.

use serde_json::Value;

use super::super::json::text;
pub(super) use sikemux_agents::acp::failure::{out_of_usage, session_gone};

/// The model Claude Code names on a message it wrote itself.
pub(super) const SYNTHETIC_MODEL: &str = "<synthetic>";

/// Whether Claude Code wrote `message`, the inner message of a record, in
/// place of an answer.
pub(super) fn is_synthetic(message: &Value) -> bool {
    text(message, "model") == Some(SYNTHETIC_MODEL)
}

pub(super) fn asks_sign_in(said: &str) -> bool {
    if says_unpaid(said) {
        return false;
    }
    let lower = said.to_ascii_lowercase();
    if lower.contains("pay or renew at") || lower.contains("settings/billing") {
        return false;
    }
    lower.contains("please run /login")
        || lower.contains("claude auth login")
        || lower.contains("this login reached its time limit")
        || lower.contains("login reached its time limit")
        || lower.contains("failed to authenticate")
        || lower.contains("authentication_failed")
        || lower.contains("oauth token has expired")
        || lower.contains("oauth token expired")
        || (lower.contains("cannot be renewed")
            && (lower.contains("login") || lower.contains("auth") || lower.contains("token")))
}

/// Whether `said` is Claude Code's word that the account's subscription is unpaid.
pub(super) fn says_unpaid(said: &str) -> bool {
    said.contains("payment is past due")
}
