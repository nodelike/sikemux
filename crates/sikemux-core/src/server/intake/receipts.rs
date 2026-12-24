//! `GraceHold` (4s buffered dispatch) + 15s `MovePayload` retraction (`undo`, `move`, `sendNow`,
//! `confirmChip`, `saveNote`, `forward`, `dismiss`) and durable `ThoughtReceiptView` lifecycle.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_board::server::board::{Adding, By, Changes, Dropping, ThoughtDumpKey};
use sikemux_calls::chat::PromptChatParams;
use sikemux_calls::chief::{OpenChiefParams, OpenSpaceChiefParams};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::changed::Topic;
use sikemux_view::intake::{
    RoutedPartView, ThoughtAction, ThoughtDelivery, ThoughtDispatchState, ThoughtListRequest,
    ThoughtReceiptActionKind, ThoughtReceiptActionRequest, ThoughtReceiptView, ThoughtTrustTier,
    ThoughtWorkKindHint,
};
use sikemux_view::work::{WorkLifecycle, WorkTrustTier};

use super::directory::RoutingDirectory;
use super::store::IntakeStore;
use crate::server::access::Peer;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat::calls as chat_calls;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, chat, chief, person_calls, Core, CoreResult};

pub(crate) const GRACE_HOLD_MS: u64 = 4_000;
pub(crate) const RETRACT_WINDOW_MS: u64 = 15_000;
const MAX_RETAINED_RECEIPTS: usize = 200;
const DEFAULT_IN_MEMORY_LIST_LIMIT: usize = 100;
const MAX_LIST_LIMIT: usize = 500;

/// Tracks concrete Stage 2 side-effects so `undo` / `move` can cleanly retract within 15s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MovePayload {
    ChatQueue {
        agent_id: String,
        message_id: String,
    },
    BoardCard {
        project: String,
        card_id: u64,
    },
    AskAnswer {
        ask_id: String,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct ReceiptRecord {
    pub(crate) view: ThoughtReceiptView,
    pub(crate) delivery: ThoughtDelivery,
    pub(crate) attachments: Vec<String>,
    pub(crate) payloads: HashMap<u16, MovePayload>,
}

#[derive(Default)]
struct ReceiptBook {
    records: HashMap<String, ReceiptRecord>,
    by_dump_id: HashMap<String, String>,
    order: VecDeque<String>,
}

pub(crate) struct ReceiptStore {
    book: Mutex<ReceiptBook>,
    db: Option<Mutex<IntakeStore>>,
    needs_you: AtomicU32,
}

impl Default for ReceiptStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PendingDispatch {
    pub(crate) part: RoutedPartView,
    pub(crate) delivery: ThoughtDelivery,
    pub(crate) attachments: Vec<String>,
    pub(crate) dump_id: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedMove {
    pub(crate) retraction: Option<MovePayload>,
    pub(crate) dispatch: PendingDispatch,
}

#[derive(Default)]
pub(crate) struct DispatchedResult {
    pub(crate) payload: Option<MovePayload>,
    pub(crate) agent_id: Option<String>,
    pub(crate) agent_cli: Option<String>,
    pub(crate) work_id: Option<u64>,
    pub(crate) work_title: Option<String>,
    pub(crate) queued_message_id: Option<String>,
}

struct ResolvedDestination {
    action: ThoughtAction,
    org_id: Option<String>,
    org_label: Option<String>,
    space_id: Option<String>,
    space_label: Option<String>,
    project: Option<String>,
    project_label: Option<String>,
    agent_cli: Option<String>,
    chief_name: Option<String>,
    work_id: Option<u64>,
    work_title: Option<String>,
    ask_id: Option<String>,
    trust_tier: ThoughtTrustTier,
}

impl ReceiptStore {
    pub(crate) fn in_memory() -> Self {
        Self {
            book: Mutex::default(),
            db: None,
            needs_you: AtomicU32::new(0),
        }
    }

    pub(crate) fn open(data_dir: Option<&Path>) -> Self {
        let Some(dir) = data_dir else {
            return Self::in_memory();
        };
        let store = match IntakeStore::open(dir) {
            Ok(store) => store,
            Err(err) => {
                eprintln!("[intake] failed to open sqlite store; falling back to in-memory: {err}");
                return Self::in_memory();
            }
        };
        let recent = store.load_recent(MAX_RETAINED_RECEIPTS);
        let needs_you = store.needs_you_count();
        let mut book = ReceiptBook::default();
        for rec in recent {
            let receipt_id = rec.view.receipt_id.clone();
            let dump_id = rec.view.dump_id.clone();
            book.by_dump_id.insert(dump_id, receipt_id.clone());
            book.records.insert(receipt_id.clone(), rec);
            book.order.push_back(receipt_id);
        }
        Self {
            book: Mutex::new(book),
            db: Some(Mutex::new(store)),
            needs_you: AtomicU32::new(needs_you),
        }
    }

    pub(crate) fn needs_you_count(&self) -> u32 {
        self.needs_you.load(Ordering::Acquire)
    }

    fn sync_needs_you(&self, book: &ReceiptBook) {
        let count = if let Some(db) = &self.db {
            db.locked().needs_you_count()
        } else {
            book.records
                .values()
                .filter(|rec| rec.view.needs_disambiguation())
                .count() as u32
        };
        self.needs_you.store(count, Ordering::Release);
    }

    fn persist_record(&self, book: &ReceiptBook, rec: &ReceiptRecord, updated_at: u64) {
        if let Some(db) = &self.db {
            if let Err(err) = db.locked().upsert(rec, updated_at) {
                eprintln!(
                    "[intake] failed to persist thought receipt {}: {err}",
                    rec.view.receipt_id
                );
            }
        }
        self.sync_needs_you(book);
    }

    fn cache_record(book: &mut ReceiptBook, record: ReceiptRecord) {
        let receipt_id = record.view.receipt_id.clone();
        let dump_id = record.view.dump_id.clone();
        let existed = book.records.contains_key(&receipt_id);
        book.by_dump_id.insert(dump_id, receipt_id.clone());
        book.records.insert(receipt_id.clone(), record);
        if !existed {
            book.order.push_back(receipt_id);
        }
        while book.order.len() > MAX_RETAINED_RECEIPTS {
            if let Some(oldest) = book.order.pop_front() {
                if let Some(removed) = book.records.remove(&oldest) {
                    book.by_dump_id.remove(&removed.view.dump_id);
                }
            }
        }
    }

    fn hydrate_if_missing(&self, book: &mut ReceiptBook, receipt_id: &str) {
        if book.records.contains_key(receipt_id) {
            return;
        }
        if let Some(db) = &self.db {
            if let Some(loaded) = db.locked().get_by_receipt_id(receipt_id) {
                Self::cache_record(book, loaded);
            }
        }
    }

    pub(crate) fn existing_for_dump(&self, dump_id: &str) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        if let Some(receipt_id) = book.by_dump_id.get(dump_id) {
            if let Some(rec) = book.records.get(receipt_id) {
                return Some(rec.view.clone());
            }
        }
        let loaded = self
            .db
            .as_ref()
            .and_then(|db| db.locked().get_by_dump_id(dump_id))?;
        let view = loaded.view.clone();
        Self::cache_record(&mut book, loaded);
        Some(view)
    }

    pub(crate) fn insert(&self, record: ReceiptRecord) -> ThoughtReceiptView {
        let mut book = self.book.locked();
        let view = record.view.clone();
        let created_at = record.view.created_at;
        let receipt_id = record.view.receipt_id.clone();
        Self::cache_record(&mut book, record);
        if let Some(stored) = book.records.get(&receipt_id) {
            self.persist_record(&book, stored, created_at);
        }
        view
    }

    pub(crate) fn get_view(&self, receipt_id: &str) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        book.records.get(receipt_id).map(|rec| rec.view.clone())
    }

    /// Returns a chronological page (oldest-to-newest within the returned slice) and `has_more`.
    pub(crate) fn list_chronological(
        &self,
        req: &ThoughtListRequest,
    ) -> (Vec<ThoughtReceiptView>, bool) {
        if let Some(db) = &self.db {
            return db.locked().list_chronological(
                req.limit,
                req.before_created_at,
                req.include_dismissed,
            );
        }
        let capped = req
            .limit
            .map(|n| (n as usize).clamp(1, MAX_LIST_LIMIT))
            .unwrap_or(DEFAULT_IN_MEMORY_LIST_LIMIT);
        let book = self.book.locked();
        let mut filtered: Vec<ThoughtReceiptView> = book
            .records
            .values()
            .filter(|rec| req.include_dismissed || !rec.view.dismissed)
            .filter(|rec| {
                req.before_created_at
                    .is_none_or(|before| rec.view.created_at < before)
            })
            .map(|rec| rec.view.clone())
            .collect();
        filtered.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.receipt_id.cmp(&a.receipt_id))
        });
        let has_more = filtered.len() > capped;
        if has_more {
            filtered.truncate(capped);
        }
        filtered.reverse();
        (filtered, has_more)
    }

    /// Lists receipts that still hold a `GraceHold` part so startup can recover them.
    pub(crate) fn pending_grace_receipts(&self) -> Vec<(String, u64)> {
        if let Some(db) = &self.db {
            return db.locked().pending_grace_receipts();
        }
        let book = self.book.locked();
        book.records
            .values()
            .filter(|rec| !rec.view.dismissed)
            .filter_map(|rec| {
                let earliest = rec
                    .view
                    .parts
                    .iter()
                    .filter(|p| p.state == ThoughtDispatchState::GraceHold)
                    .filter_map(|p| p.grace_until_ms)
                    .min()?;
                Some((rec.view.receipt_id.clone(), earliest))
            })
            .collect()
    }

    /// Returns pending dispatches for parts whose `GraceHold` window elapsed.
    pub(crate) fn take_due_grace_parts(
        &self,
        receipt_id: &str,
        now_ms: u64,
    ) -> Vec<PendingDispatch> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let Some(rec) = book.records.get(receipt_id) else {
            return Vec::new();
        };
        if rec.view.dismissed {
            return Vec::new();
        }
        rec.view
            .parts
            .iter()
            .filter(|part| {
                part.state == ThoughtDispatchState::GraceHold
                    && part.grace_until_ms.is_some_and(|until| now_ms >= until)
            })
            .map(|part| PendingDispatch {
                part: part.clone(),
                delivery: rec.delivery,
                attachments: rec.attachments.clone(),
                dump_id: rec.view.dump_id.clone(),
            })
            .collect()
    }

    /// Returns the shortest remaining delay (in ms) for any still-pending `GraceHold` part on
    /// this receipt, or `None` if no `GraceHold` part remains.
    pub(crate) fn next_grace_delay_ms(&self, receipt_id: &str, now_ms: u64) -> Option<u64> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book.records.get(receipt_id)?;
        if rec.view.dismissed {
            return None;
        }
        rec.view
            .parts
            .iter()
            .filter(|part| part.state == ThoughtDispatchState::GraceHold)
            .filter_map(|part| part.grace_until_ms)
            .map(|until| until.saturating_sub(now_ms))
            .min()
    }

    /// Marks a part as dispatched after Stage 2 execution completes.
    pub(crate) fn mark_dispatched(
        &self,
        receipt_id: &str,
        part_idx: u16,
        now_ms: u64,
        dispatched: DispatchedResult,
    ) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book.records.get_mut(receipt_id)?;
        let part = rec.view.parts.iter_mut().find(|p| p.part_idx == part_idx)?;
        if matches!(
            part.state,
            ThoughtDispatchState::Undone
                | ThoughtDispatchState::Moved
                | ThoughtDispatchState::SavedNote
        ) {
            return Some(rec.view.clone());
        }
        part.state = ThoughtDispatchState::Dispatched;
        part.grace_until_ms = None;
        part.retract_until_ms = Some(now_ms.saturating_add(RETRACT_WINDOW_MS));
        part.blocked_reason = None;
        if dispatched.agent_id.is_some() {
            part.target_agent_id = dispatched.agent_id;
        }
        if dispatched.agent_cli.is_some() {
            part.target_agent_cli = dispatched.agent_cli;
        }
        if dispatched.work_id.is_some() {
            part.target_work_id = dispatched.work_id;
        }
        if dispatched.work_title.is_some() {
            part.target_work_title = dispatched.work_title;
        }
        if dispatched.queued_message_id.is_some() {
            part.queued_message_id = dispatched.queued_message_id;
        }
        if let Some(payload) = dispatched.payload {
            rec.payloads.insert(part_idx, payload);
        }
        let snapshot = rec.clone();
        let view = snapshot.view.clone();
        self.persist_record(&book, &snapshot, now_ms);
        Some(view)
    }

    /// Transitions a failed Stage 2 dispatch cleanly out of `GraceHold` (or a retracted `Move`)
    /// into an actionable `TriageDraft` with a human-readable error reason so the person can
    /// retry (`sendNow`), redirect (`move`), or save as a note.
    pub(crate) fn mark_dispatch_failed(
        &self,
        receipt_id: &str,
        part_idx: u16,
        now_ms: u64,
        reason: String,
        allow_from_dispatched: bool,
    ) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book.records.get_mut(receipt_id)?;
        let part = rec.view.parts.iter_mut().find(|p| p.part_idx == part_idx)?;
        if matches!(
            part.state,
            ThoughtDispatchState::Undone
                | ThoughtDispatchState::Moved
                | ThoughtDispatchState::SavedNote
        ) || (part.state == ThoughtDispatchState::Dispatched && !allow_from_dispatched)
        {
            return Some(rec.view.clone());
        }
        let message = format_dispatch_failure(&reason);
        part.state = ThoughtDispatchState::TriageDraft;
        part.grace_until_ms = None;
        part.retract_until_ms = None;
        part.blocked_reason = Some(message.clone());
        part.rationale = Some(message);
        let snapshot = rec.clone();
        let view = snapshot.view.clone();
        self.persist_record(&book, &snapshot, now_ms);
        Some(view)
    }

    /// Pure state transition for `undo`: cancels `GraceHold` parts immediately, or returns
    /// `MovePayload` handles to retract `Dispatched` parts still within the 15s window.
    pub(crate) fn apply_undo(
        &self,
        receipt_id: &str,
        part_idx: Option<u16>,
        now_ms: u64,
    ) -> Result<(ThoughtReceiptView, Vec<MovePayload>), String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book
            .records
            .get_mut(receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{receipt_id}'"))?;

        let mut retractions = Vec::new();
        let mut matched_any = false;
        for part in &mut rec.view.parts {
            if part_idx.is_some_and(|wanted| part.part_idx != wanted) {
                continue;
            }
            matched_any = true;
            match part.state {
                ThoughtDispatchState::GraceHold
                | ThoughtDispatchState::Disambiguate
                | ThoughtDispatchState::TriageDraft
                | ThoughtDispatchState::AwaitingConfirmation
                | ThoughtDispatchState::SavedNote => {
                    part.state = ThoughtDispatchState::Undone;
                    part.grace_until_ms = None;
                    part.retract_until_ms = None;
                    part.blocked_reason = None;
                }
                ThoughtDispatchState::Dispatched => {
                    if let Some(MovePayload::AskAnswer { .. }) = rec.payloads.get(&part.part_idx) {
                        return Err(
                            "Answered Ask cannot be retracted after dispatch; reply directly instead"
                                .to_owned(),
                        );
                    }
                    let within_window = part.retract_until_ms.is_some_and(|until| now_ms <= until);
                    if !within_window {
                        return Err(
                            "15s retraction window expired; open the target to follow up"
                                .to_owned(),
                        );
                    }
                    if let Some(payload) = rec.payloads.remove(&part.part_idx) {
                        retractions.push(payload);
                    }
                    part.state = ThoughtDispatchState::Undone;
                    part.retract_until_ms = None;
                }
                ThoughtDispatchState::BlockedBoundary
                | ThoughtDispatchState::Undone
                | ThoughtDispatchState::Moved => {}
            }
        }
        if !matched_any {
            return Err("requested part index not found on receipt".to_owned());
        }
        let snapshot = rec.clone();
        let view = snapshot.view.clone();
        self.persist_record(&book, &snapshot, now_ms);
        Ok((view, retractions))
    }

    /// Saves a pending/ambiguous thought part locally as a note without dispatching anywhere.
    pub(crate) fn apply_save_note(
        &self,
        receipt_id: &str,
        part_idx: Option<u16>,
        now_ms: u64,
    ) -> Result<ThoughtReceiptView, String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book
            .records
            .get_mut(receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{receipt_id}'"))?;

        let mut matched_any = false;
        for part in &mut rec.view.parts {
            if part_idx.is_some_and(|wanted| part.part_idx != wanted) {
                continue;
            }
            matched_any = true;
            match part.state {
                ThoughtDispatchState::GraceHold
                | ThoughtDispatchState::Disambiguate
                | ThoughtDispatchState::TriageDraft
                | ThoughtDispatchState::AwaitingConfirmation
                | ThoughtDispatchState::SavedNote => {
                    part.state = ThoughtDispatchState::SavedNote;
                    part.grace_until_ms = None;
                    part.retract_until_ms = None;
                    part.chips.clear();
                    part.blocked_reason = None;
                }
                ThoughtDispatchState::Dispatched | ThoughtDispatchState::Moved => {
                    return Err(
                        "Already routed thought cannot be turned into a saved note; use Undo within 15s"
                            .to_owned(),
                    );
                }
                ThoughtDispatchState::BlockedBoundary => {
                    part.state = ThoughtDispatchState::SavedNote;
                    part.grace_until_ms = None;
                    part.retract_until_ms = None;
                    part.chips.clear();
                    part.blocked_reason = None;
                }
                ThoughtDispatchState::Undone => {
                    part.state = ThoughtDispatchState::SavedNote;
                }
            }
        }
        if !matched_any {
            return Err("requested part index not found on receipt".to_owned());
        }
        let snapshot = rec.clone();
        let view = snapshot.view.clone();
        self.persist_record(&book, &snapshot, now_ms);
        Ok(view)
    }

    /// Dismisses a thought receipt from the active chronological transcript and clears any
    /// still-pending `GraceHold` parts so it cannot dispatch after dismissal.
    pub(crate) fn apply_dismiss(
        &self,
        receipt_id: &str,
        now_ms: u64,
    ) -> Result<ThoughtReceiptView, String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book
            .records
            .get_mut(receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{receipt_id}'"))?;
        rec.view.dismissed = true;
        for part in &mut rec.view.parts {
            if part.state == ThoughtDispatchState::GraceHold {
                part.state = ThoughtDispatchState::Undone;
                part.grace_until_ms = None;
                part.retract_until_ms = None;
            }
        }
        let snapshot = rec.clone();
        let view = snapshot.view.clone();
        self.persist_record(&book, &snapshot, now_ms);
        Ok(view)
    }

    /// Pure state transition preparing `sendNow` dispatch for eligible `GraceHold`,
    /// explicitly confirmed `AwaitingConfirmation`, or retryable `TriageDraft` parts.
    pub(crate) fn prepare_send_now(
        &self,
        receipt_id: &str,
        part_idx: Option<u16>,
        confirm_production: bool,
    ) -> Result<Vec<PendingDispatch>, String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book
            .records
            .get(receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{receipt_id}'"))?;

        let mut to_dispatch = Vec::new();
        let mut matched_any = false;
        for part in &rec.view.parts {
            if part_idx.is_some_and(|wanted| part.part_idx != wanted) {
                continue;
            }
            matched_any = true;
            match part.state {
                ThoughtDispatchState::GraceHold => {
                    to_dispatch.push(PendingDispatch {
                        part: part.clone(),
                        delivery: rec.delivery,
                        attachments: rec.attachments.clone(),
                        dump_id: rec.view.dump_id.clone(),
                    });
                }
                ThoughtDispatchState::AwaitingConfirmation => {
                    if part.trust_tier.is_production() && !confirm_production {
                        return Err(
                            "Production action requires explicit confirmProduction: true"
                                .to_owned(),
                        );
                    }
                    to_dispatch.push(PendingDispatch {
                        part: part.clone(),
                        delivery: rec.delivery,
                        attachments: rec.attachments.clone(),
                        dump_id: rec.view.dump_id.clone(),
                    });
                }
                ThoughtDispatchState::TriageDraft => {
                    if has_concrete_dispatch_target(part) {
                        if part.trust_tier.is_production() && !confirm_production {
                            return Err(
                                "Production action requires explicit confirmProduction: true"
                                    .to_owned(),
                            );
                        }
                        to_dispatch.push(PendingDispatch {
                            part: part.clone(),
                            delivery: rec.delivery,
                            attachments: rec.attachments.clone(),
                            dump_id: rec.view.dump_id.clone(),
                        });
                    } else if part_idx.is_some() {
                        return Err(
                            "Part has no routing target yet; move it to a project or space first"
                                .to_owned(),
                        );
                    }
                }
                ThoughtDispatchState::BlockedBoundary => {
                    return Err(part
                        .blocked_reason
                        .clone()
                        .unwrap_or_else(|| "Part is blocked by security boundary".to_owned()));
                }
                _ => {}
            }
        }
        if !matched_any {
            return Err("requested part index not found on receipt".to_owned());
        }
        Ok(to_dispatch)
    }

    /// Pure state transition for `confirmChip` (either selecting a disambiguation chip or
    /// confirming an `AwaitingConfirmation` part).
    pub(crate) fn prepare_confirm_chip(
        &self,
        req: &ThoughtReceiptActionRequest,
    ) -> Result<PendingDispatch, String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, &req.receipt_id);
        let rec = book
            .records
            .get_mut(&req.receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id))?;

        let target_idx = req.part_idx.unwrap_or(0);
        let part = rec
            .view
            .parts
            .iter_mut()
            .find(|p| p.part_idx == target_idx)
            .ok_or_else(|| format!("part {target_idx} not found on receipt"))?;

        if part.state == ThoughtDispatchState::BlockedBoundary {
            return Err(part
                .blocked_reason
                .clone()
                .unwrap_or_else(|| "Part is blocked by security boundary".to_owned()));
        }

        if let Some(chip_id) = req.chip_id.as_deref() {
            let chip = part
                .chips
                .iter()
                .find(|c| c.chip_id == chip_id)
                .cloned()
                .ok_or_else(|| format!("disambiguation chip '{chip_id}' not found"))?;
            if chip.trust_tier.is_production() && !req.confirm_production {
                return Err(
                    "Selected Production chip requires explicit confirmProduction: true".to_owned(),
                );
            }
            part.action = chip.action;
            part.org_id = chip.org_id;
            part.org_label = chip.org_label;
            part.space_id = chip.space_id;
            part.space_label = chip.space_label;
            part.project = chip.project;
            part.project_label = chip.project_label;
            part.target_agent_cli = chip.target_agent_cli;
            part.target_work_id = chip.work_id;
            part.target_work_title = chip.target_work_title;
            part.target_ask_id = chip.ask_id;
            part.trust_tier = chip.trust_tier;
            part.chips.clear();
            part.blocked_reason = None;
        } else if part.state == ThoughtDispatchState::AwaitingConfirmation {
            if part.trust_tier.is_production() && !req.confirm_production {
                return Err(
                    "Production Ask/action requires explicit confirmProduction: true".to_owned(),
                );
            }
            part.blocked_reason = None;
        } else {
            return Err("confirmChip requires chipId or an awaitingConfirmation part".to_owned());
        }

        Ok(PendingDispatch {
            part: part.clone(),
            delivery: rec.delivery,
            attachments: rec.attachments.clone(),
            dump_id: rec.view.dump_id.clone(),
        })
    }

    /// Pure state transition for `move`: retracts Target A (if dispatched within 15s) or cancels
    /// `GraceHold`, re-targets to Target B, enforces Production confirmation, and returns the
    /// retraction handle + updated part to dispatch. Also supports sending a `SavedNote` to a target.
    pub(crate) fn prepare_move(
        &self,
        req: &ThoughtReceiptActionRequest,
        directory: &RoutingDirectory,
        now_ms: u64,
    ) -> Result<PreparedMove, String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, &req.receipt_id);
        let rec = book
            .records
            .get_mut(&req.receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id))?;

        let target_idx = req.part_idx.unwrap_or(0);
        let part_pos = rec
            .view
            .parts
            .iter()
            .position(|p| p.part_idx == target_idx)
            .ok_or_else(|| format!("part {target_idx} not found on receipt"))?;

        let existing = rec
            .view
            .parts
            .get(part_pos)
            .ok_or_else(|| format!("part {target_idx} not found on receipt"))?;
        let needs_retraction = match existing.state {
            ThoughtDispatchState::Dispatched => {
                if let Some(MovePayload::AskAnswer { .. }) = rec.payloads.get(&target_idx) {
                    return Err("Answered Ask cannot be moved after dispatch".to_owned());
                }
                let within_window = existing
                    .retract_until_ms
                    .is_some_and(|until| now_ms <= until);
                if !within_window {
                    return Err("15s move retraction window expired".to_owned());
                }
                true
            }
            ThoughtDispatchState::GraceHold
            | ThoughtDispatchState::Disambiguate
            | ThoughtDispatchState::TriageDraft
            | ThoughtDispatchState::AwaitingConfirmation
            | ThoughtDispatchState::SavedNote
            | ThoughtDispatchState::Undone => false,
            ThoughtDispatchState::BlockedBoundary => {
                return Err(
                    "Cannot move a boundary-blocked part; rephrase within a single org".to_owned(),
                );
            }
            ThoughtDispatchState::Moved => {
                return Err("Part was already moved".to_owned());
            }
        };

        let dest = resolve_action_destination(req, directory, "move")?;

        // Only consume the retraction payload once all validations have passed.
        let retraction = if needs_retraction {
            rec.payloads.remove(&target_idx)
        } else {
            None
        };

        let part = rec
            .view
            .parts
            .get_mut(part_pos)
            .ok_or_else(|| format!("part {target_idx} not found on receipt"))?;
        apply_destination(part, dest);

        Ok(PreparedMove {
            retraction,
            dispatch: PendingDispatch {
                part: part.clone(),
                delivery: rec.delivery,
                attachments: rec.attachments.clone(),
                dump_id: rec.view.dump_id.clone(),
            },
        })
    }

    /// Appends a new forwarded part on the same receipt without retracting the original target,
    /// supporting Dedicated Space's "Forward to another project" overflow action.
    pub(crate) fn prepare_forward(
        &self,
        req: &ThoughtReceiptActionRequest,
        directory: &RoutingDirectory,
    ) -> Result<PendingDispatch, String> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, &req.receipt_id);
        let rec = book
            .records
            .get_mut(&req.receipt_id)
            .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id))?;

        let source_idx = req.part_idx.unwrap_or(0);
        let source = rec
            .view
            .parts
            .iter()
            .find(|p| p.part_idx == source_idx)
            .cloned()
            .ok_or_else(|| format!("part {source_idx} not found on receipt"))?;

        if source.state == ThoughtDispatchState::BlockedBoundary {
            return Err(
                "Cannot forward a boundary-blocked part; rephrase within a single org".to_owned(),
            );
        }

        let dest = resolve_action_destination(req, directory, "forward")?;
        let next_idx = rec
            .view
            .parts
            .iter()
            .map(|p| p.part_idx)
            .max()
            .unwrap_or(0)
            .saturating_add(1);

        let mut forwarded = RoutedPartView {
            part_idx: next_idx,
            cleaned_segment: source.cleaned_segment,
            action: dest.action,
            state: ThoughtDispatchState::GraceHold,
            trust_tier: dest.trust_tier,
            work_kind_hint: source.work_kind_hint,
            org_id: None,
            org_label: None,
            space_id: None,
            space_label: None,
            project: None,
            project_label: None,
            target_agent_id: None,
            target_agent_cli: None,
            target_chief_name: None,
            target_work_id: None,
            target_work_title: None,
            target_ask_id: None,
            prefilled_answer: None,
            confidence: 1.0,
            stage: 0,
            rationale: Some("Forwarded by person from Thought Dump".to_owned()),
            blocked_reason: None,
            chips: Vec::new(),
            grace_until_ms: None,
            retract_until_ms: None,
            queued_message_id: None,
        };
        apply_destination(&mut forwarded, dest);
        rec.view.parts.push(forwarded.clone());

        Ok(PendingDispatch {
            part: forwarded,
            delivery: rec.delivery,
            attachments: rec.attachments.clone(),
            dump_id: rec.view.dump_id.clone(),
        })
    }

    pub(crate) fn rollback_failed_forward(&self, receipt_id: &str, part_idx: u16) {
        let mut book = self.book.locked();
        if let Some(rec) = book.records.get_mut(receipt_id) {
            rec.view.parts.retain(|p| p.part_idx != part_idx);
        }
    }

    pub(crate) fn mark_moved(
        &self,
        receipt_id: &str,
        part_idx: u16,
        now_ms: u64,
        dispatched: DispatchedResult,
    ) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        self.hydrate_if_missing(&mut book, receipt_id);
        let rec = book.records.get_mut(receipt_id)?;
        let part = rec.view.parts.iter_mut().find(|p| p.part_idx == part_idx)?;
        part.state = ThoughtDispatchState::Moved;
        part.grace_until_ms = None;
        part.retract_until_ms = Some(now_ms.saturating_add(RETRACT_WINDOW_MS));
        part.blocked_reason = None;
        if dispatched.agent_id.is_some() {
            part.target_agent_id = dispatched.agent_id;
        }
        if dispatched.agent_cli.is_some() {
            part.target_agent_cli = dispatched.agent_cli;
        }
        if dispatched.work_id.is_some() {
            part.target_work_id = dispatched.work_id;
        }
        if dispatched.work_title.is_some() {
            part.target_work_title = dispatched.work_title;
        }
        if dispatched.queued_message_id.is_some() {
            part.queued_message_id = dispatched.queued_message_id;
        }
        if let Some(payload) = dispatched.payload {
            rec.payloads.insert(part_idx, payload);
        }
        let snapshot = rec.clone();
        let view = snapshot.view.clone();
        self.persist_record(&book, &snapshot, now_ms);
        Some(view)
    }
}

fn resolve_action_destination(
    req: &ThoughtReceiptActionRequest,
    directory: &RoutingDirectory,
    verb: &str,
) -> Result<ResolvedDestination, String> {
    let resolved_project = req
        .target_project
        .as_deref()
        .and_then(|p| directory.project_by_slug_or_name(p));
    let resolved_space = req
        .target_space_id
        .as_deref()
        .and_then(|s| directory.space_by_slug_or_name(s))
        .or_else(|| {
            resolved_project
                .and_then(|p| p.space_id.as_deref())
                .and_then(|sid| directory.space_by_id(sid))
        });
    let resolved_ask = req
        .target_ask_id
        .as_deref()
        .and_then(|id| directory.ask_by_id_or_nonce(id));
    let resolved_work = req.target_work_id.and_then(|wid| {
        let project_hint = resolved_project
            .map(|p| p.path.as_str())
            .or(req.target_project.as_deref());
        directory.work_by_id_and_project(wid, project_hint)
    });

    let new_tier = if resolved_ask.is_some_and(|a| a.trust_tier.is_production())
        || resolved_work.is_some_and(|w| w.trust_tier.is_production())
    {
        ThoughtTrustTier::Production
    } else {
        ThoughtTrustTier::Internal
    };

    if new_tier.is_production() && !req.confirm_production {
        return Err(format!(
            "Target for {verb} is Production and requires explicit confirmProduction: true"
        ));
    }

    let action = if let Some(action) = req.target_action {
        action
    } else if resolved_ask.is_some() {
        ThoughtAction::AnswerAsk
    } else if req.target_work_id.is_some() {
        ThoughtAction::AppendWork
    } else if resolved_project.is_some() || req.target_project.is_some() {
        ThoughtAction::RouteProjectChief
    } else if resolved_space.is_some() || req.target_space_id.is_some() {
        ThoughtAction::RouteSpaceChief
    } else {
        return Err(format!(
            "{verb} requires a destination project, space, work, or ask"
        ));
    };

    let project = resolved_project
        .map(|p| p.path.clone())
        .or_else(|| resolved_work.map(|w| w.project.clone()))
        .or_else(|| resolved_ask.map(|a| a.project.clone()))
        .or_else(|| req.target_project.clone());
    let project_entry = project
        .as_deref()
        .and_then(|p| directory.project_by_path(p))
        .or(resolved_project);
    let space_id = resolved_space
        .map(|s| s.id.clone())
        .or_else(|| resolved_work.and_then(|w| w.space_id.clone()))
        .or_else(|| resolved_ask.and_then(|a| a.space_id.clone()))
        .or_else(|| project_entry.and_then(|p| p.space_id.clone()))
        .or_else(|| req.target_space_id.clone());
    let space_entry = space_id
        .as_deref()
        .and_then(|sid| directory.space_by_id(sid))
        .or(resolved_space);
    let org_id = resolved_ask
        .and_then(|a| a.org_id.clone())
        .or_else(|| resolved_work.and_then(|w| w.org_id.clone()))
        .or_else(|| project_entry.and_then(|p| p.org_id.clone()))
        .or_else(|| space_entry.and_then(|s| s.org_id.clone()));
    let org_label = org_id
        .as_deref()
        .and_then(|oid| directory.org_label_for(oid))
        .map(str::to_owned);

    Ok(ResolvedDestination {
        action,
        org_id,
        org_label,
        space_id,
        space_label: space_entry.map(|s| s.name.clone()),
        project,
        project_label: project_entry.map(|p| p.name.clone()),
        agent_cli: project_entry
            .and_then(|p| p.chief_cli.clone())
            .or_else(|| space_entry.and_then(|s| s.chief_cli.clone())),
        chief_name: project_entry
            .and_then(|p| p.chief_name.clone())
            .or_else(|| space_entry.and_then(|s| s.chief_name.clone())),
        work_id: req.target_work_id,
        work_title: resolved_work.map(|w| w.title.clone()),
        ask_id: resolved_ask
            .map(|a| a.id.clone())
            .or_else(|| req.target_ask_id.clone()),
        trust_tier: new_tier,
    })
}

fn apply_destination(part: &mut RoutedPartView, dest: ResolvedDestination) {
    part.action = dest.action;
    part.org_id = dest.org_id;
    part.org_label = dest.org_label;
    part.space_id = dest.space_id;
    part.space_label = dest.space_label;
    part.project = dest.project;
    part.project_label = dest.project_label;
    part.target_agent_cli = dest.agent_cli;
    part.target_chief_name = dest.chief_name;
    part.target_work_id = dest.work_id;
    part.target_work_title = dest.work_title;
    part.target_ask_id = dest.ask_id;
    part.trust_tier = dest.trust_tier;
    part.grace_until_ms = None;
    part.chips.clear();
    part.blocked_reason = None;
}

/// Emits live `Topic::Thoughts` notifications and refreshes `DeviceView` whenever the global
/// rail badge count (`thoughts_need_you`) changes.
pub(crate) fn notify_thoughts_changed(core: &Core, prev_needs_you: u32) {
    core.changed(What::Read(Topic::Thoughts));
    if core.intake().receipts.needs_you_count() != prev_needs_you {
        core.changed(What::View);
    }
}

/// Spawns a single non-blocking grace timer for a receipt that has `GraceHold` parts.
pub(crate) fn schedule_grace_flush(core: Arc<Core>, peer: Peer, receipt_id: String) {
    schedule_grace_flush_after(core, peer, receipt_id, GRACE_HOLD_MS);
}

/// Spawns a grace timer with a custom delay (used by startup recovery for persisted `GraceHold` items).
pub(crate) fn schedule_grace_flush_after(
    core: Arc<Core>,
    peer: Peer,
    receipt_id: String,
    delay_ms: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        let mut now_ms = epoch_ms();
        let mut due = core
            .intake()
            .receipts
            .take_due_grace_parts(&receipt_id, now_ms);
        // Guard against small monotonic-vs-wall-clock skew between `sleep` and `epoch_ms()`.
        if due.is_empty() {
            if let Some(remaining_ms) = core
                .intake()
                .receipts
                .next_grace_delay_ms(&receipt_id, now_ms)
            {
                if remaining_ms > 0 && remaining_ms <= GRACE_HOLD_MS {
                    tokio::time::sleep(Duration::from_millis(remaining_ms)).await;
                    now_ms = epoch_ms();
                    due = core
                        .intake()
                        .receipts
                        .take_due_grace_parts(&receipt_id, now_ms);
                }
            }
        }
        if due.is_empty() {
            return;
        }
        let prev_needs_you = core.intake().receipts.needs_you_count();
        let mut changed_any = false;
        for item in due {
            match dispatch_part_live(
                &core,
                &peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await
            {
                Ok(dispatched) => {
                    core.intake().receipts.mark_dispatched(
                        &receipt_id,
                        item.part.part_idx,
                        epoch_ms(),
                        dispatched,
                    );
                    changed_any = true;
                }
                Err(err) => {
                    let reason = err.to_string();
                    eprintln!(
                        "[intake] thought receipt {} part {} dispatch failed: {reason}",
                        receipt_id, item.part.part_idx
                    );
                    core.intake().receipts.mark_dispatch_failed(
                        &receipt_id,
                        item.part.part_idx,
                        epoch_ms(),
                        reason,
                        false,
                    );
                    changed_any = true;
                }
            }
        }
        if changed_any {
            notify_thoughts_changed(&core, prev_needs_you);
        }
    })
}

/// Resolves a routed project reference (folder path from `RoutingDirectory` or a direct project
/// id) to the workspace project `id` expected by `chief::open`.
pub(crate) fn resolve_chief_project_id(core: &Core, target: &str) -> String {
    let projects = core.workspaces().projects();
    if let Some(project) = projects.iter().find(|project| project.id == target) {
        return project.id.clone();
    }
    let target_path = Path::new(target);
    if let Some(project) = projects
        .iter()
        .find(|project| project.path == target_path || project.path.to_string_lossy() == target)
    {
        return project.id.clone();
    }
    if let Ok(real_target) = sikemux_process::files::real_path(target_path) {
        if let Some(project) = projects.iter().find(|project| {
            project.path == real_target
                || sikemux_process::files::real_path(&project.path)
                    .ok()
                    .as_ref()
                    == Some(&real_target)
        }) {
            return project.id.clone();
        }
    }
    target.to_owned()
}

/// A thought's words with the files dropped with it listed under them, as Work holds only words.
pub(super) fn with_files(words: &str, files: &[String]) -> String {
    if files.is_empty() {
        return words.to_owned();
    }
    let listed: Vec<String> = files.iter().map(|path| format!("- {path}")).collect();
    format!("{words}\n\nAttached files:\n{}", listed.join("\n"))
}

/// Executes Stage 2 delivery into existing Sikemux Core primitives (`chief`, `chat`, `board`, `person_calls`).
pub(crate) async fn dispatch_part_live(
    core: &Arc<Core>,
    peer: &Peer,
    part: &RoutedPartView,
    delivery: ThoughtDelivery,
    attachments: &[String],
    dump_id: &str,
) -> CoreResult<DispatchedResult> {
    let steer = matches!(delivery, ThoughtDelivery::Steer);
    match part.action {
        ThoughtAction::RouteProjectChief => {
            let project_ref = part
                .project
                .as_deref()
                .ok_or_else(|| "missing target project for chief routing".to_owned())?;
            let project = resolve_chief_project_id(core, project_ref);
            let opened = chief::open(core, OpenChiefParams { project }).await?;
            let agent_cli = core
                .workspaces()
                .agent(&opened.agent_id)
                .map(|agent| agent.provider);
            let msg_id = format!("thought-{}-{}", dump_id, part.part_idx);
            let params = PromptChatParams {
                agent_id: opened.agent_id.clone(),
                message_id: Some(msg_id.clone()),
                text: part.cleaned_segment.clone(),
                paths: attachments.to_vec(),
                context: Vec::new(),
                steer,
            };
            chat_calls::prompt_chat(core, params).await?;
            Ok(DispatchedResult {
                payload: Some(MovePayload::ChatQueue {
                    agent_id: opened.agent_id.clone(),
                    message_id: msg_id.clone(),
                }),
                agent_id: Some(opened.agent_id),
                agent_cli,
                work_id: None,
                work_title: None,
                queued_message_id: Some(msg_id),
            })
        }
        ThoughtAction::RouteSpaceChief => {
            let space = part
                .space_id
                .clone()
                .ok_or_else(|| "missing target space for space chief routing".to_owned())?;
            let opened = chief::open_space(core, OpenSpaceChiefParams { space }).await?;
            let agent_cli = core
                .workspaces()
                .agent(&opened.agent_id)
                .map(|agent| agent.provider);
            let msg_id = format!("thought-{}-{}", dump_id, part.part_idx);
            let params = PromptChatParams {
                agent_id: opened.agent_id.clone(),
                message_id: Some(msg_id.clone()),
                text: part.cleaned_segment.clone(),
                paths: attachments.to_vec(),
                context: Vec::new(),
                steer,
            };
            chat_calls::prompt_chat(core, params).await?;
            Ok(DispatchedResult {
                payload: Some(MovePayload::ChatQueue {
                    agent_id: opened.agent_id.clone(),
                    message_id: msg_id.clone(),
                }),
                agent_id: Some(opened.agent_id),
                agent_cli,
                work_id: None,
                work_title: None,
                queued_message_id: Some(msg_id),
            })
        }
        ThoughtAction::SpawnWork | ThoughtAction::AppendWork => {
            let project = part
                .project
                .clone()
                .ok_or_else(|| "missing target project for work routing".to_owned())?;
            let title = work_title_from_segment(&part.cleaned_segment);
            let lifecycle = match part.work_kind_hint.unwrap_or_default() {
                ThoughtWorkKindHint::Finite => WorkLifecycle::Finite,
                ThoughtWorkKindHint::Standing => WorkLifecycle::Standing,
            };
            let trust_tier = if part.trust_tier.is_production() {
                WorkTrustTier::Production
            } else {
                WorkTrustTier::Internal
            };
            let adding = Adding {
                title: title.clone(),
                details: with_files(&part.cleaned_segment, attachments),
                thought_dump: Some(ThoughtDumpKey {
                    dump_id: dump_id.to_owned(),
                    part_idx: part.part_idx,
                }),
                trust_tier,
                lifecycle,
                ..Adding::default()
            };
            let (card_id, _) = board::add_card(core, &project, &By::Person, adding, None)?;
            Ok(DispatchedResult {
                payload: Some(MovePayload::BoardCard { project, card_id }),
                agent_id: None,
                agent_cli: None,
                work_id: Some(card_id),
                work_title: Some(title),
                queued_message_id: None,
            })
        }
        ThoughtAction::AnswerAsk => {
            let ask_id = part
                .target_ask_id
                .clone()
                .ok_or_else(|| "missing target Ask id".to_owned())?;
            let answer_text = part
                .prefilled_answer
                .clone()
                .unwrap_or_else(|| part.cleaned_segment.clone());
            person_calls::answer(
                core,
                peer,
                AnswerCallParams {
                    id: ask_id.clone(),
                    option: None,
                    options: Vec::new(),
                    note: None,
                    words: Some(answer_text),
                    fine: false,
                    paths: attachments.to_vec(),
                    from_push: false,
                },
            )
            .await?;
            Ok(DispatchedResult {
                payload: Some(MovePayload::AskAnswer { ask_id }),
                agent_id: None,
                agent_cli: None,
                work_id: None,
                work_title: None,
                queued_message_id: None,
            })
        }
        ThoughtAction::EscalateDisambiguate => Ok(DispatchedResult::default()),
    }
}

/// Retracts a previously dispatched Stage 2 side-effect when the person hits Undo or Move within 15s.
pub(crate) fn retract_payload_live(core: &Core, payload: MovePayload) {
    match payload {
        MovePayload::ChatQueue {
            agent_id,
            message_id,
        } => {
            let _ = chat::queue::remove(core, &agent_id, &[message_id]);
        }
        MovePayload::BoardCard { project, card_id } => {
            let changes = Changes {
                drop: Some(Dropping::Drop {
                    why: "Retracted from thought dump receipt".to_owned(),
                    instead: None,
                }),
                ..Changes::default()
            };
            let _ = board::change_card(core, &project, &By::Person, card_id, changes);
        }
        MovePayload::AskAnswer { .. } => {}
    }
}

pub(crate) async fn handle_receipt_action(
    core: &Arc<Core>,
    peer: &Peer,
    req: ThoughtReceiptActionRequest,
) -> CoreResult<ThoughtReceiptView> {
    let now_ms = epoch_ms();
    let prev_needs_you = core.intake().receipts.needs_you_count();
    let result = match req.action {
        ThoughtReceiptActionKind::Undo => {
            let (view, retractions) =
                core.intake()
                    .receipts
                    .apply_undo(&req.receipt_id, req.part_idx, now_ms)?;
            for payload in retractions {
                retract_payload_live(core, payload);
            }
            Ok(view)
        }
        ThoughtReceiptActionKind::SaveNote => {
            let view =
                core.intake()
                    .receipts
                    .apply_save_note(&req.receipt_id, req.part_idx, now_ms)?;
            Ok(view)
        }
        ThoughtReceiptActionKind::Dismiss => {
            let view = core
                .intake()
                .receipts
                .apply_dismiss(&req.receipt_id, now_ms)?;
            Ok(view)
        }
        ThoughtReceiptActionKind::SendNow => {
            let due = core.intake().receipts.prepare_send_now(
                &req.receipt_id,
                req.part_idx,
                req.confirm_production,
            )?;
            let mut first_error = None;
            for item in due {
                match dispatch_part_live(
                    core,
                    peer,
                    &item.part,
                    item.delivery,
                    &item.attachments,
                    &item.dump_id,
                )
                .await
                {
                    Ok(dispatched) => {
                        core.intake().receipts.mark_dispatched(
                            &req.receipt_id,
                            item.part.part_idx,
                            epoch_ms(),
                            dispatched,
                        );
                    }
                    Err(err) => {
                        core.intake().receipts.mark_dispatch_failed(
                            &req.receipt_id,
                            item.part.part_idx,
                            epoch_ms(),
                            err.to_string(),
                            false,
                        );
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
            if let Some(err) = first_error {
                notify_thoughts_changed(core, prev_needs_you);
                return Err(err);
            }
            core.intake()
                .receipts
                .get_view(&req.receipt_id)
                .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into())
        }
        ThoughtReceiptActionKind::ConfirmChip => {
            let item = core.intake().receipts.prepare_confirm_chip(&req)?;
            match dispatch_part_live(
                core,
                peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await
            {
                Ok(dispatched) => core
                    .intake()
                    .receipts
                    .mark_dispatched(&req.receipt_id, item.part.part_idx, epoch_ms(), dispatched)
                    .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into()),
                Err(err) => {
                    core.intake().receipts.mark_dispatch_failed(
                        &req.receipt_id,
                        item.part.part_idx,
                        epoch_ms(),
                        err.to_string(),
                        false,
                    );
                    notify_thoughts_changed(core, prev_needs_you);
                    Err(err)
                }
            }
        }
        ThoughtReceiptActionKind::Move => {
            let directory = core.intake().directory.snapshot_from_core(core);
            let prepared = core
                .intake()
                .receipts
                .prepare_move(&req, &directory, now_ms)?;
            if let Some(payload) = prepared.retraction {
                retract_payload_live(core, payload);
            }
            let item = prepared.dispatch;
            match dispatch_part_live(
                core,
                peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await
            {
                Ok(dispatched) => core
                    .intake()
                    .receipts
                    .mark_moved(&req.receipt_id, item.part.part_idx, epoch_ms(), dispatched)
                    .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into()),
                Err(err) => {
                    core.intake().receipts.mark_dispatch_failed(
                        &req.receipt_id,
                        item.part.part_idx,
                        epoch_ms(),
                        err.to_string(),
                        true,
                    );
                    notify_thoughts_changed(core, prev_needs_you);
                    Err(err)
                }
            }
        }
        ThoughtReceiptActionKind::Forward => {
            let directory = core.intake().directory.snapshot_from_core(core);
            let item = core.intake().receipts.prepare_forward(&req, &directory)?;
            let part_idx = item.part.part_idx;
            match dispatch_part_live(
                core,
                peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await
            {
                Ok(dispatched) => core
                    .intake()
                    .receipts
                    .mark_dispatched(&req.receipt_id, part_idx, epoch_ms(), dispatched)
                    .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into()),
                Err(err) => {
                    core.intake()
                        .receipts
                        .rollback_failed_forward(&req.receipt_id, part_idx);
                    Err(err)
                }
            }
        }
    };
    if result.is_ok() {
        notify_thoughts_changed(core, prev_needs_you);
    }
    result
}

fn has_concrete_dispatch_target(part: &RoutedPartView) -> bool {
    match part.action {
        ThoughtAction::RouteProjectChief | ThoughtAction::SpawnWork | ThoughtAction::AppendWork => {
            part.project
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
        }
        ThoughtAction::RouteSpaceChief => part
            .space_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        ThoughtAction::AnswerAsk => part
            .target_ask_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty()),
        ThoughtAction::EscalateDisambiguate => false,
    }
}

fn format_dispatch_failure(reason: &str) -> String {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        "Could not deliver thought; retry or move to another target".to_owned()
    } else if trimmed.starts_with("Could not deliver:") {
        trimmed.to_owned()
    } else {
        format!("Could not deliver: {trimmed}")
    }
}

fn work_title_from_segment(segment: &str) -> String {
    let single_line = segment.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return "New thought dump work".to_owned();
    }
    if single_line.chars().count() <= 120 {
        return single_line;
    }
    let mut clipped: String = single_line.chars().take(119).collect();
    clipped.push('…');
    clipped
}
