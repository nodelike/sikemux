//! Canonical `work_id` parsing and the uniform 4-field `do_not_retry` delivery contract
//! shared across `work`, `ask`, `message`, and `worker` tool responses.

use std::borrow::Cow;

use serde_json::{json, Value};

pub(crate) const DELIVERY_SAVED_AND_NOTIFIED: &str = "saved_and_notified";
pub(crate) const DELIVERY_STEERED: &str = "steered";
pub(crate) const DELIVERY_STARTED_TURN: &str = "started_turn";
pub(crate) const DELIVERY_SCHEDULED: &str = "scheduled";
pub(crate) const DELIVERY_REOPENED: &str = "reopened";
pub(crate) const DELIVERY_ALREADY_DELIVERED: &str = "already_delivered";
pub(crate) const DELIVERY_HELD: &str = "held";
pub(crate) const DELIVERY_DROPPED: &str = "dropped";
pub(crate) const DELIVERY_NOT_SENT: &str = "not_sent";

pub(crate) const NEXT_WAIT_FOR_UPDATE: &str = "wait_for_update (do_not_retry)";
pub(crate) const NEXT_END_TURN: &str = "end_turn_and_wait (do_not_retry)";
pub(crate) const NEXT_CONTINUE: &str = "continue (do_not_retry)";

/// One canonical Work reference accepted across all tools (`work_id`):
/// - `"work_42"`, `"#42"`, `"42"`, or integer `42` -> local board item `42`
/// - `"work_<slug>"` or opaque ledger/request ID -> canonical Work Ledger ID
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorkIdRef {
    Board(i64),
    Ledger(String),
}

impl WorkIdRef {
    pub(crate) fn canonical(&self) -> String {
        match self {
            Self::Board(id) => format!("work_{id}"),
            Self::Ledger(id) => id.clone(),
        }
    }

    pub(crate) fn board_id(&self) -> Option<i64> {
        match self {
            Self::Board(id) => Some(*id),
            Self::Ledger(_) => None,
        }
    }

    pub(crate) fn ledger_id(&self) -> Option<&str> {
        match self {
            Self::Board(_) => None,
            Self::Ledger(id) => Some(id.as_str()),
        }
    }
}

pub(crate) fn parse_work_id_str(raw: &str) -> Result<WorkIdRef, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("work_id must be nonempty".into());
    }
    if trimmed.len() > 128 {
        return Err("work_id is too long (at most 128 chars)".into());
    }
    if let Some(num) = trimmed
        .strip_prefix("work_")
        .or_else(|| trimmed.strip_prefix('#'))
        .and_then(|rest| {
            (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then_some(rest)
        })
    {
        let id = num
            .parse::<i64>()
            .map_err(|_| format!("invalid work_id '{trimmed}'"))?;
        if id <= 0 {
            return Err("work_id must be a positive id".into());
        }
        return Ok(WorkIdRef::Board(id));
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let id = trimmed
            .parse::<i64>()
            .map_err(|_| format!("invalid work_id '{trimmed}'"))?;
        if id <= 0 {
            return Err("work_id must be a positive id".into());
        }
        return Ok(WorkIdRef::Board(id));
    }
    Ok(WorkIdRef::Ledger(trimmed.to_owned()))
}

pub(crate) fn parse_work_id_value(value: &Value) -> Result<Option<WorkIdRef>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(num) => {
            let id = num
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or_else(|| "work_id must be a positive id".to_owned())?;
            Ok(Some(WorkIdRef::Board(id)))
        }
        Value::String(raw) => {
            if raw.trim().is_empty() {
                Ok(None)
            } else {
                parse_work_id_str(raw).map(Some)
            }
        }
        _ => Err("work_id must be a work id string (for example 'work_42')".into()),
    }
}

pub(crate) fn parse_work_id(params: &Value) -> Result<Option<WorkIdRef>, String> {
    match params.get("work_id") {
        None => Ok(None),
        Some(value) => parse_work_id_value(value),
    }
}

pub(crate) fn board_task_id(params: &Value) -> Result<Option<i64>, String> {
    Ok(parse_work_id(params)?.and_then(|work| work.board_id()))
}

/// Uniform 4-field `do_not_retry` delivery receipt returned by `work`, `ask`, `message`,
/// and `worker` steering actions. Never emits raw `queued` or `recipientOnline` booleans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeliveryReceipt {
    pub id: String,
    pub thread: String,
    pub delivery: &'static str,
    pub next: Cow<'static, str>,
}

impl DeliveryReceipt {
    pub(crate) fn new(
        id: impl Into<String>,
        thread: impl Into<String>,
        delivery: &'static str,
        next: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            id: id.into(),
            thread: thread.into(),
            delivery,
            next: next.into(),
        }
    }

    pub(crate) fn saved_and_notified(id: impl Into<String>, thread: impl Into<String>) -> Self {
        Self::new(
            id,
            thread,
            DELIVERY_SAVED_AND_NOTIFIED,
            NEXT_WAIT_FOR_UPDATE,
        )
    }

    pub(crate) fn into_value(self) -> Value {
        json!({
            "id": self.id,
            "thread": self.thread,
            "delivery": self.delivery,
            "next": self.next,
        })
    }
}

/// Maps internal local-mailbox delivery labels onto the uniform 4-field `do_not_retry`
/// delivery & next-step values.
pub(crate) fn local_message_receipt(
    id: impl Into<String>,
    thread: impl Into<String>,
    raw_delivery: &str,
) -> DeliveryReceipt {
    let (delivery, next) = match raw_delivery {
        "steered" => (DELIVERY_STEERED, NEXT_WAIT_FOR_UPDATE),
        "newTurn" => (DELIVERY_STARTED_TURN, NEXT_WAIT_FOR_UPDATE),
        "waiting" => (DELIVERY_SCHEDULED, NEXT_WAIT_FOR_UPDATE),
        "reopened" => (DELIVERY_REOPENED, NEXT_WAIT_FOR_UPDATE),
        "repeat" => (DELIVERY_ALREADY_DELIVERED, NEXT_CONTINUE),
        "held" => (DELIVERY_HELD, NEXT_CONTINUE),
        "dropped" => (DELIVERY_DROPPED, NEXT_CONTINUE),
        _ => (DELIVERY_SAVED_AND_NOTIFIED, NEXT_WAIT_FOR_UPDATE),
    };
    DeliveryReceipt::new(id, thread, delivery, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_work_id_variants() {
        assert_eq!(parse_work_id_str("work_42"), Ok(WorkIdRef::Board(42)));
        assert_eq!(parse_work_id_str("#42"), Ok(WorkIdRef::Board(42)));
        assert_eq!(parse_work_id_str("42"), Ok(WorkIdRef::Board(42)));
        assert_eq!(
            parse_work_id_str("work_01a2cbdd"),
            Ok(WorkIdRef::Ledger("work_01a2cbdd".into()))
        );
        assert_eq!(WorkIdRef::Board(7).canonical(), "work_7");
        assert!(parse_work_id_str("").is_err());
        assert!(parse_work_id_str("0").is_err());
        assert!(parse_work_id_str("work_0").is_err());
    }

    #[test]
    fn receipt_emits_exact_four_field_do_not_retry_shape() {
        let value = DeliveryReceipt::saved_and_notified("work_abc", "work_abc").into_value();
        let map = value.as_object().expect("receipt object");
        assert_eq!(map.len(), 4);
        assert_eq!(map.get("id"), Some(&json!("work_abc")));
        assert_eq!(map.get("thread"), Some(&json!("work_abc")));
        assert_eq!(map.get("delivery"), Some(&json!("saved_and_notified")));
        assert_eq!(
            map.get("next"),
            Some(&json!("wait_for_update (do_not_retry)"))
        );
        assert!(!map.contains_key("queued"));
        assert!(!map.contains_key("recipientOnline"));
    }
}
