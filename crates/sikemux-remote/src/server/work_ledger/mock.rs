//! Deterministic in-memory `/v1/work-ledger` server and per-user client for
//! multi-teammate integration tests (CAS conflicts, ScopeEpoch RBAC, zero-plaintext,
//! and `/v1/live` sync receipts).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use sikemux_accounts::protocol::{ErrorCode, ErrorDetail};
use sikemux_accounts::work_ledger::{
    find_forbidden_plaintext_fields, WorkLedgerConflictDetail, WorkLedgerConflictError,
    WorkLedgerEvent, WorkLedgerEventAppendRequest, WorkLedgerEventAppendResponse,
    WorkLedgerEventListResponse, WorkLedgerItem, WorkLedgerItemCreateRequest,
    WorkLedgerItemListResponse, WorkLedgerItemUpdateRequest, WorkLedgerListQuery, WorkLedgerStatus,
    WorkLedgerSyncReceipt,
};
use sikemux_crypto::work_ledger::{build_work_event_aad, build_work_item_aad};

use super::client::{WorkLedgerApi, WorkLedgerClientError, WorkLedgerFuture};

#[derive(Default)]
struct Inner {
    /// Active members per `scope_id`.
    members: HashMap<String, BTreeSet<String>>,
    /// Existing epochs per `scope_id`.
    epochs: HashMap<String, BTreeSet<u32>>,
    /// Scopes whose latest epoch has `rotate_required = true`.
    rotate_required: HashSet<String>,
    /// Canonical items indexed by `work_id`.
    items: BTreeMap<String, WorkLedgerItem>,
    /// Append-only events indexed by `work_id`.
    events: HashMap<String, Vec<WorkLedgerEvent>>,
    /// Emitted `/v1/live` receipts per `user_id`.
    live_receipts: HashMap<String, Vec<WorkLedgerSyncReceipt>>,
    next_live_event_id: i64,
    clock_seq: u64,
}

impl Inner {
    fn next_timestamp(&mut self) -> String {
        self.clock_seq = self.clock_seq.saturating_add(1);
        format!(
            "2027-01-01T00:00:{:02}.{:03}Z",
            (self.clock_seq / 1000) % 60,
            self.clock_seq % 1000
        )
    }

    fn is_member(&self, scope_id: &str, user_id: &str) -> bool {
        if let Some(owner) = scope_id.strip_prefix("personal:") {
            return owner == user_id;
        }
        self.members
            .get(scope_id)
            .is_some_and(|set| set.contains(user_id))
    }

    fn active_write_epoch(&self, scope_id: &str, epoch: u32) -> Result<(), WorkLedgerClientError> {
        let Some(latest) = self
            .epochs
            .get(scope_id)
            .and_then(|set| set.iter().next_back().copied())
        else {
            return Err(WorkLedgerClientError::InvalidInput(
                "scope epoch does not exist".into(),
            ));
        };
        if self.rotate_required.contains(scope_id) {
            return Err(WorkLedgerClientError::Http {
                status: 409,
                message: "scope requires epoch rotation before accepting writes".into(),
            });
        }
        if epoch != latest {
            return Err(WorkLedgerClientError::Http {
                status: 409,
                message: format!("epoch {epoch} is not the active write epoch ({latest})"),
            });
        }
        Ok(())
    }

    fn recipients(&self, scope_id: &str) -> Vec<String> {
        if let Some(owner) = scope_id.strip_prefix("personal:") {
            return vec![owner.to_owned()];
        }
        self.members
            .get(scope_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn emit_receipt(&mut self, item: &WorkLedgerItem) {
        let recipients = self.recipients(&item.scope_id);
        for user_id in recipients {
            self.next_live_event_id = self.next_live_event_id.saturating_add(1);
            let receipt = WorkLedgerSyncReceipt {
                event_id: self.next_live_event_id,
                at: item.updated_at.clone(),
                work_id: item.work_id.clone(),
                scope_id: item.scope_id.clone(),
                version: item.version,
                event_seq: item.latest_event_seq,
                status: item.status,
            };
            self.live_receipts.entry(user_id).or_default().push(receipt);
        }
    }
}

/// In-memory server enforcing ScopeEpoch membership, canonical AAD, CAS, and idempotency.
#[derive(Clone, Default)]
pub struct MockWorkLedgerServer {
    inner: Arc<Mutex<Inner>>,
}

impl MockWorkLedgerServer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn grant_scope(&self, scope_id: &str, epoch: u32, members: &[&str]) {
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .epochs
                .entry(scope_id.to_owned())
                .or_default()
                .insert(epoch);
            guard.rotate_required.remove(scope_id);
            let set = guard.members.entry(scope_id.to_owned()).or_default();
            for member in members {
                set.insert((*member).to_owned());
            }
        }
    }

    pub fn set_rotate_required(&self, scope_id: &str, required: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            if required {
                guard.rotate_required.insert(scope_id.to_owned());
            } else {
                guard.rotate_required.remove(scope_id);
            }
        }
    }

    pub fn revoke_member(&self, scope_id: &str, user_id: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(set) = guard.members.get_mut(scope_id) {
                set.remove(user_id);
            }
        }
    }

    pub fn client_for(&self, user_id: &str, device_id: Option<&str>) -> MockWorkLedgerClient {
        MockWorkLedgerClient {
            server: self.clone(),
            user_id: user_id.to_owned(),
            device_id: device_id.map(str::to_owned),
        }
    }

    pub fn drain_live_receipts(&self, user_id: &str) -> Vec<WorkLedgerSyncReceipt> {
        let Ok(mut guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard.live_receipts.remove(user_id).unwrap_or_default()
    }

    pub fn raw_items_snapshot(&self) -> Vec<WorkLedgerItem> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard.items.values().cloned().collect()
    }

    pub fn raw_events_snapshot(&self, work_id: &str) -> Vec<WorkLedgerEvent> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard.events.get(work_id).cloned().unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct MockWorkLedgerClient {
    server: MockWorkLedgerServer,
    user_id: String,
    device_id: Option<String>,
}

fn conflict_err(item: &WorkLedgerItem, expected_version: u64) -> WorkLedgerClientError {
    WorkLedgerClientError::Conflict(Box::new(WorkLedgerConflictError {
        error: ErrorDetail {
            code: ErrorCode::Conflict,
            message: format!(
                "version conflict on {}: expected {}, current {}",
                item.work_id, expected_version, item.version
            ),
            request_id: "mock-req".to_owned(),
            reverify_within_minutes: None,
            org: None,
            retry_after_seconds: None,
            locked_until: None,
            lockout_reason: None,
        },
        conflict: WorkLedgerConflictDetail {
            work_id: item.work_id.clone(),
            expected_version,
            current_version: item.version,
            current_status: item.status,
            latest_event_seq: item.latest_event_seq,
            updated_at: item.updated_at.clone(),
            item: item.clone(),
        },
    }))
}

fn check_zero_plaintext<T: serde::Serialize>(body: &T) -> Result<(), WorkLedgerClientError> {
    let val = serde_json::to_value(body)
        .map_err(|e| WorkLedgerClientError::InvalidInput(e.to_string()))?;
    let forbidden = find_forbidden_plaintext_fields(&val);
    if !forbidden.is_empty() {
        return Err(WorkLedgerClientError::InvalidInput(format!(
            "forbidden plaintext fields: {}",
            forbidden.join(", ")
        )));
    }
    Ok(())
}

impl WorkLedgerApi for MockWorkLedgerClient {
    fn create_item<'a>(
        &'a self,
        request: &'a WorkLedgerItemCreateRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerItem> {
        Box::pin(async move {
            check_zero_plaintext(request)?;
            let mut guard = self
                .server
                .inner
                .lock()
                .map_err(|_| WorkLedgerClientError::Transport("lock poisoned".into()))?;
            if !guard.is_member(&request.scope_id, &self.user_id) {
                return Err(WorkLedgerClientError::Forbidden(
                    "not an active scope member".into(),
                ));
            }
            guard.active_write_epoch(&request.scope_id, request.epoch)?;
            if let Some(existing) = guard.items.get(&request.work_id) {
                if existing.scope_id == request.scope_id {
                    return Err(conflict_err(existing, 0));
                }
                return Err(WorkLedgerClientError::InvalidInput(
                    "invalid or unavailable workId".into(),
                ));
            }
            let expected_aad =
                build_work_item_aad(&request.scope_id, request.epoch, &request.work_id, 1)
                    .map_err(|e| WorkLedgerClientError::InvalidInput(e.to_string()))?;
            if request.aad != expected_aad {
                return Err(WorkLedgerClientError::InvalidInput(
                    "canonical item AAD mismatch".into(),
                ));
            }
            if let Some(owner) = &request.owner_user_id {
                if !guard.is_member(&request.scope_id, owner) {
                    return Err(WorkLedgerClientError::Forbidden(
                        "ownerUserId is not a scope member".into(),
                    ));
                }
            }
            let requester = request
                .requester_user_id
                .clone()
                .unwrap_or_else(|| self.user_id.clone());
            if !guard.is_member(&request.scope_id, &requester) {
                return Err(WorkLedgerClientError::Forbidden(
                    "requesterUserId is not a scope member".into(),
                ));
            }
            let now = guard.next_timestamp();
            let initial_seq = if request.initial_event.is_some() {
                1
            } else {
                0
            };
            if let Some(init) = &request.initial_event {
                let ev_aad = build_work_event_aad(
                    &request.scope_id,
                    request.epoch,
                    &request.work_id,
                    &init.event_id,
                )
                .map_err(|e| WorkLedgerClientError::InvalidInput(e.to_string()))?;
                if init.aad != ev_aad {
                    return Err(WorkLedgerClientError::InvalidInput(
                        "canonical event AAD mismatch".into(),
                    ));
                }
                let ev = WorkLedgerEvent {
                    work_id: request.work_id.clone(),
                    seq: 1,
                    event_id: init.event_id.clone(),
                    scope_id: request.scope_id.clone(),
                    epoch: request.epoch,
                    kind: init.kind,
                    actor_user_id: self.user_id.clone(),
                    actor_device_id: self.device_id.clone(),
                    ciphertext: init.ciphertext.clone(),
                    nonce: init.nonce.clone(),
                    aad: init.aad.clone(),
                    created_at: now.clone(),
                };
                guard
                    .events
                    .entry(request.work_id.clone())
                    .or_default()
                    .push(ev);
            }
            let item = WorkLedgerItem {
                work_id: request.work_id.clone(),
                scope_id: request.scope_id.clone(),
                epoch: request.epoch,
                version: 1,
                status: request.status.unwrap_or(WorkLedgerStatus::Open),
                creator_user_id: self.user_id.clone(),
                owner_user_id: request.owner_user_id.clone(),
                requester_user_id: Some(requester),
                updated_by_user_id: self.user_id.clone(),
                updated_by_device_id: self.device_id.clone(),
                ciphertext: request.ciphertext.clone(),
                nonce: request.nonce.clone(),
                aad: request.aad.clone(),
                latest_event_seq: initial_seq,
                created_at: now.clone(),
                updated_at: now,
            };
            guard.items.insert(item.work_id.clone(), item.clone());
            guard.emit_receipt(&item);
            Ok(item)
        })
    }

    fn list_items<'a>(
        &'a self,
        scope_id: &'a str,
        query: &'a WorkLedgerListQuery,
    ) -> WorkLedgerFuture<'a, WorkLedgerItemListResponse> {
        Box::pin(async move {
            let guard = self
                .server
                .inner
                .lock()
                .map_err(|_| WorkLedgerClientError::Transport("lock poisoned".into()))?;
            if !guard.is_member(scope_id, &self.user_id) {
                return Err(WorkLedgerClientError::Forbidden(
                    "not an active scope member".into(),
                ));
            }
            let server_time = format!(
                "2027-01-01T00:00:{:02}.{:03}Z",
                (guard.clock_seq / 1000) % 60,
                guard.clock_seq % 1000
            );
            let mut items: Vec<WorkLedgerItem> = guard
                .items
                .values()
                .filter(|item| item.scope_id == scope_id)
                .filter(|item| {
                    query
                        .since
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .is_none_or(|since| item.updated_at.as_str() >= since)
                })
                .filter(|item| {
                    query
                        .owner_user_id
                        .as_deref()
                        .is_none_or(|o| item.owner_user_id.as_deref() == Some(o))
                })
                .filter(|item| {
                    query
                        .requester_user_id
                        .as_deref()
                        .is_none_or(|r| item.requester_user_id.as_deref() == Some(r))
                })
                .filter(|item| match query.status.as_deref() {
                    None | Some("") => true,
                    Some("active") => item.status.is_active(),
                    Some(csv) => csv
                        .split(',')
                        .filter_map(|part| WorkLedgerStatus::parse(part.trim()))
                        .any(|st| st == item.status),
                })
                .cloned()
                .collect();
            items.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.work_id.cmp(&a.work_id))
            });
            if let Some(cursor) = query.cursor.as_deref().filter(|c| !c.is_empty()) {
                if let Some((cursor_ts, cursor_id)) = cursor.split_once('|') {
                    items.retain(|it| {
                        it.updated_at.as_str() < cursor_ts
                            || (it.updated_at.as_str() == cursor_ts
                                && it.work_id.as_str() < cursor_id)
                    });
                }
            }
            let limit = query.limit.unwrap_or(50).clamp(1, 100) as usize;
            let has_more = items.len() > limit;
            if has_more {
                items.truncate(limit);
            }
            let next_cursor = if has_more {
                items
                    .last()
                    .map(|last| format!("{}|{}", last.updated_at, last.work_id))
            } else {
                None
            };
            Ok(WorkLedgerItemListResponse {
                scope_id: scope_id.to_owned(),
                items,
                next_cursor,
                server_time,
            })
        })
    }

    fn get_item<'a>(&'a self, work_id: &'a str) -> WorkLedgerFuture<'a, WorkLedgerItem> {
        Box::pin(async move {
            let guard = self
                .server
                .inner
                .lock()
                .map_err(|_| WorkLedgerClientError::Transport("lock poisoned".into()))?;
            let item = guard
                .items
                .get(work_id)
                .ok_or_else(|| WorkLedgerClientError::NotFound(work_id.to_owned()))?;
            if !guard.is_member(&item.scope_id, &self.user_id) {
                return Err(WorkLedgerClientError::NotFound(work_id.to_owned()));
            }
            Ok(item.clone())
        })
    }

    fn update_item<'a>(
        &'a self,
        work_id: &'a str,
        request: &'a WorkLedgerItemUpdateRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerItem> {
        Box::pin(async move {
            check_zero_plaintext(request)?;
            let mut guard = self
                .server
                .inner
                .lock()
                .map_err(|_| WorkLedgerClientError::Transport("lock poisoned".into()))?;
            let existing = guard
                .items
                .get(work_id)
                .cloned()
                .ok_or_else(|| WorkLedgerClientError::NotFound(work_id.to_owned()))?;
            if !guard.is_member(&existing.scope_id, &self.user_id) {
                return Err(WorkLedgerClientError::NotFound(work_id.to_owned()));
            }
            if existing.version != request.expected_version {
                return Err(conflict_err(&existing, request.expected_version));
            }
            if request.epoch < existing.epoch {
                return Err(WorkLedgerClientError::InvalidInput(
                    "invalid or downgraded scope epoch".into(),
                ));
            }
            guard.active_write_epoch(&existing.scope_id, request.epoch)?;
            let next_version = existing.version.saturating_add(1);
            let expected_aad =
                build_work_item_aad(&existing.scope_id, request.epoch, work_id, next_version)
                    .map_err(|e| WorkLedgerClientError::InvalidInput(e.to_string()))?;
            if request.aad != expected_aad {
                return Err(WorkLedgerClientError::InvalidInput(
                    "canonical item AAD mismatch".into(),
                ));
            }
            let next_owner = if request.clear_owner.unwrap_or(false) {
                None
            } else if let Some(owner) = &request.owner_user_id {
                if !guard.is_member(&existing.scope_id, owner) {
                    return Err(WorkLedgerClientError::Forbidden(
                        "ownerUserId is not a scope member".into(),
                    ));
                }
                Some(owner.clone())
            } else {
                existing.owner_user_id.clone()
            };
            let next_requester = if let Some(req) = &request.requester_user_id {
                if !guard.is_member(&existing.scope_id, req) {
                    return Err(WorkLedgerClientError::Forbidden(
                        "requesterUserId is not a scope member".into(),
                    ));
                }
                Some(req.clone())
            } else {
                existing.requester_user_id.clone()
            };
            let now = guard.next_timestamp();
            let updated = WorkLedgerItem {
                epoch: request.epoch,
                version: next_version,
                status: request.status.unwrap_or(existing.status),
                owner_user_id: next_owner,
                requester_user_id: next_requester,
                updated_by_user_id: self.user_id.clone(),
                updated_by_device_id: self.device_id.clone(),
                ciphertext: request.ciphertext.clone(),
                nonce: request.nonce.clone(),
                aad: request.aad.clone(),
                updated_at: now,
                ..existing
            };
            guard.items.insert(work_id.to_owned(), updated.clone());
            guard.emit_receipt(&updated);
            Ok(updated)
        })
    }

    fn append_event<'a>(
        &'a self,
        work_id: &'a str,
        request: &'a WorkLedgerEventAppendRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerEventAppendResponse> {
        Box::pin(async move {
            check_zero_plaintext(request)?;
            let mut guard = self
                .server
                .inner
                .lock()
                .map_err(|_| WorkLedgerClientError::Transport("lock poisoned".into()))?;
            let existing = guard
                .items
                .get(work_id)
                .cloned()
                .ok_or_else(|| WorkLedgerClientError::NotFound(work_id.to_owned()))?;
            if !guard.is_member(&existing.scope_id, &self.user_id) {
                return Err(WorkLedgerClientError::NotFound(work_id.to_owned()));
            }
            if let Some(prior) = guard
                .events
                .get(work_id)
                .and_then(|list| list.iter().find(|ev| ev.event_id == request.event_id))
                .cloned()
            {
                if prior.actor_user_id != self.user_id
                    || prior.kind != request.kind
                    || prior.epoch != request.epoch
                    || prior.aad != request.aad
                {
                    return Err(WorkLedgerClientError::Http {
                        status: 409,
                        message: "event already exists with different actor or metadata".into(),
                    });
                }
                if let Some(upd) = &request.item_update {
                    if existing.version <= upd.expected_version {
                        return Err(conflict_err(&existing, upd.expected_version));
                    }
                }
                return Ok(WorkLedgerEventAppendResponse {
                    event: prior,
                    item: existing,
                    deduplicated: true,
                });
            }
            if request.epoch < existing.epoch {
                return Err(WorkLedgerClientError::InvalidInput(
                    "invalid or downgraded scope epoch".into(),
                ));
            }
            guard.active_write_epoch(&existing.scope_id, request.epoch)?;
            let expected_ev_aad = build_work_event_aad(
                &existing.scope_id,
                request.epoch,
                work_id,
                &request.event_id,
            )
            .map_err(|e| WorkLedgerClientError::InvalidInput(e.to_string()))?;
            if request.aad != expected_ev_aad {
                return Err(WorkLedgerClientError::InvalidInput(
                    "canonical event AAD mismatch".into(),
                ));
            }
            let mut updated = existing.clone();
            if let Some(upd) = &request.item_update {
                if existing.version != upd.expected_version {
                    return Err(conflict_err(&existing, upd.expected_version));
                }
                if upd.epoch < existing.epoch {
                    return Err(WorkLedgerClientError::InvalidInput(
                        "invalid itemUpdate epoch".into(),
                    ));
                }
                guard.active_write_epoch(&existing.scope_id, upd.epoch)?;
                let next_version = existing.version.saturating_add(1);
                let expected_item_aad =
                    build_work_item_aad(&existing.scope_id, upd.epoch, work_id, next_version)
                        .map_err(|e| WorkLedgerClientError::InvalidInput(e.to_string()))?;
                if upd.aad != expected_item_aad {
                    return Err(WorkLedgerClientError::InvalidInput(
                        "canonical itemUpdate AAD mismatch".into(),
                    ));
                }
                updated.epoch = upd.epoch;
                updated.version = next_version;
                updated.status = upd.status.unwrap_or(existing.status);
                if upd.clear_owner.unwrap_or(false) {
                    updated.owner_user_id = None;
                } else if let Some(owner) = &upd.owner_user_id {
                    if !guard.is_member(&existing.scope_id, owner) {
                        return Err(WorkLedgerClientError::Forbidden(
                            "ownerUserId is not a scope member".into(),
                        ));
                    }
                    updated.owner_user_id = Some(owner.clone());
                }
                if let Some(req) = &upd.requester_user_id {
                    if !guard.is_member(&existing.scope_id, req) {
                        return Err(WorkLedgerClientError::Forbidden(
                            "requesterUserId is not a scope member".into(),
                        ));
                    }
                    updated.requester_user_id = Some(req.clone());
                }
                updated.updated_by_user_id = self.user_id.clone();
                updated.updated_by_device_id = self.device_id.clone();
                updated.ciphertext = upd.ciphertext.clone();
                updated.nonce = upd.nonce.clone();
                updated.aad = upd.aad.clone();
            }
            let now = guard.next_timestamp();
            let next_seq = existing.latest_event_seq.saturating_add(1);
            updated.latest_event_seq = next_seq;
            updated.updated_at = now.clone();
            let ev = WorkLedgerEvent {
                work_id: work_id.to_owned(),
                seq: next_seq,
                event_id: request.event_id.clone(),
                scope_id: existing.scope_id.clone(),
                epoch: request.epoch,
                kind: request.kind,
                actor_user_id: self.user_id.clone(),
                actor_device_id: self.device_id.clone(),
                ciphertext: request.ciphertext.clone(),
                nonce: request.nonce.clone(),
                aad: request.aad.clone(),
                created_at: now,
            };
            guard
                .events
                .entry(work_id.to_owned())
                .or_default()
                .push(ev.clone());
            guard.items.insert(work_id.to_owned(), updated.clone());
            guard.emit_receipt(&updated);
            Ok(WorkLedgerEventAppendResponse {
                event: ev,
                item: updated,
                deduplicated: false,
            })
        })
    }

    fn list_events<'a>(
        &'a self,
        work_id: &'a str,
        after_seq: Option<u64>,
        limit: Option<u32>,
    ) -> WorkLedgerFuture<'a, WorkLedgerEventListResponse> {
        Box::pin(async move {
            let guard = self
                .server
                .inner
                .lock()
                .map_err(|_| WorkLedgerClientError::Transport("lock poisoned".into()))?;
            let item = guard
                .items
                .get(work_id)
                .ok_or_else(|| WorkLedgerClientError::NotFound(work_id.to_owned()))?;
            if !guard.is_member(&item.scope_id, &self.user_id) {
                return Err(WorkLedgerClientError::NotFound(work_id.to_owned()));
            }
            let min_seq = after_seq.unwrap_or(0);
            let max_items = limit.unwrap_or(50).clamp(1, 100) as usize;
            let all: Vec<WorkLedgerEvent> = guard
                .events
                .get(work_id)
                .map(|list| list.iter().filter(|ev| ev.seq > min_seq).cloned().collect())
                .unwrap_or_default();
            let has_more = all.len() > max_items;
            let events = all.into_iter().take(max_items).collect();
            Ok(WorkLedgerEventListResponse {
                work_id: work_id.to_owned(),
                events,
                latest_seq: item.latest_event_seq,
                has_more,
            })
        })
    }
}
