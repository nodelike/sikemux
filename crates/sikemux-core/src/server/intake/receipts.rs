//! `GraceHold` (4s buffered dispatch) + 15s `MovePayload` retraction (`undo`, `move`, `sendNow`,
//! `confirmChip`) and unified `ThoughtReceiptView` lifecycle management.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_board::server::board::{Adding, By, Changes, Dropping, ThoughtDumpKey};
use sikemux_calls::chat::PromptChatParams;
use sikemux_calls::chief::{OpenChiefParams, OpenSpaceChiefParams};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::intake::{
    RoutedPartView, ThoughtAction, ThoughtDelivery, ThoughtDispatchState, ThoughtReceiptActionKind,
    ThoughtReceiptActionRequest, ThoughtReceiptView, ThoughtTrustTier, ThoughtWorkKindHint,
};
use sikemux_view::work::{WorkLifecycle, WorkTrustTier};

use super::directory::RoutingDirectory;
use crate::server::access::Peer;
use crate::server::chat::calls as chat_calls;
use crate::server::parts::Parts;
use crate::server::{board, chat, chief, person_calls, Core, CoreResult};

pub(crate) const GRACE_HOLD_MS: u64 = 4_000;
pub(crate) const RETRACT_WINDOW_MS: u64 = 15_000;
const MAX_RETAINED_RECEIPTS: usize = 200;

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

#[derive(Default)]
pub(crate) struct ReceiptStore {
    book: Mutex<ReceiptBook>,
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

pub(crate) struct DispatchedResult {
    pub(crate) payload: Option<MovePayload>,
    pub(crate) agent_id: Option<String>,
    pub(crate) work_id: Option<u64>,
    pub(crate) queued_message_id: Option<String>,
}

impl ReceiptStore {
    pub(crate) fn existing_for_dump(&self, dump_id: &str) -> Option<ThoughtReceiptView> {
        let book = self.book.locked();
        let receipt_id = book.by_dump_id.get(dump_id)?;
        book.records.get(receipt_id).map(|rec| rec.view.clone())
    }

    pub(crate) fn insert(&self, record: ReceiptRecord) -> ThoughtReceiptView {
        let mut book = self.book.locked();
        let receipt_id = record.view.receipt_id.clone();
        let dump_id = record.view.dump_id.clone();
        let view = record.view.clone();
        book.by_dump_id.insert(dump_id, receipt_id.clone());
        book.records.insert(receipt_id.clone(), record);
        book.order.push_back(receipt_id);
        while book.order.len() > MAX_RETAINED_RECEIPTS {
            if let Some(oldest) = book.order.pop_front() {
                if let Some(removed) = book.records.remove(&oldest) {
                    book.by_dump_id.remove(&removed.view.dump_id);
                }
            }
        }
        view
    }

    pub(crate) fn get_view(&self, receipt_id: &str) -> Option<ThoughtReceiptView> {
        self.book
            .locked()
            .records
            .get(receipt_id)
            .map(|rec| rec.view.clone())
    }

    /// Returns pending dispatches for parts whose `GraceHold` window elapsed.
    pub(crate) fn take_due_grace_parts(
        &self,
        receipt_id: &str,
        now_ms: u64,
    ) -> Vec<PendingDispatch> {
        let book = self.book.locked();
        let Some(rec) = book.records.get(receipt_id) else {
            return Vec::new();
        };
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

    /// Marks a part as dispatched after Stage 2 execution completes.
    pub(crate) fn mark_dispatched(
        &self,
        receipt_id: &str,
        part_idx: u16,
        now_ms: u64,
        dispatched: DispatchedResult,
    ) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        let rec = book.records.get_mut(receipt_id)?;
        let part = rec.view.parts.iter_mut().find(|p| p.part_idx == part_idx)?;
        if matches!(
            part.state,
            ThoughtDispatchState::Undone | ThoughtDispatchState::Moved
        ) {
            return Some(rec.view.clone());
        }
        part.state = ThoughtDispatchState::Dispatched;
        part.grace_until_ms = None;
        part.retract_until_ms = Some(now_ms.saturating_add(RETRACT_WINDOW_MS));
        if dispatched.agent_id.is_some() {
            part.target_agent_id = dispatched.agent_id;
        }
        if dispatched.work_id.is_some() {
            part.target_work_id = dispatched.work_id;
        }
        if dispatched.queued_message_id.is_some() {
            part.queued_message_id = dispatched.queued_message_id;
        }
        if let Some(payload) = dispatched.payload {
            rec.payloads.insert(part_idx, payload);
        }
        Some(rec.view.clone())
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
                | ThoughtDispatchState::AwaitingConfirmation => {
                    part.state = ThoughtDispatchState::Undone;
                    part.grace_until_ms = None;
                    part.retract_until_ms = None;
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
        Ok((rec.view.clone(), retractions))
    }

    /// Pure state transition preparing `sendNow` dispatch for eligible `GraceHold` (or
    /// explicitly confirmed `AwaitingConfirmation`) parts.
    pub(crate) fn prepare_send_now(
        &self,
        receipt_id: &str,
        part_idx: Option<u16>,
        confirm_production: bool,
    ) -> Result<Vec<PendingDispatch>, String> {
        let book = self.book.locked();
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
            part.target_work_id = chip.work_id;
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
    /// retraction handle + updated part to dispatch.
    pub(crate) fn prepare_move(
        &self,
        req: &ThoughtReceiptActionRequest,
        directory: &RoutingDirectory,
        now_ms: u64,
    ) -> Result<PreparedMove, String> {
        let mut book = self.book.locked();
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

        let new_tier = if resolved_ask.is_some_and(|a| a.trust_tier.is_production())
            || req.target_work_id.is_some_and(|wid| {
                directory
                    .works
                    .iter()
                    .any(|w| w.id == wid && w.trust_tier.is_production())
            }) {
            ThoughtTrustTier::Production
        } else {
            ThoughtTrustTier::Internal
        };

        if new_tier.is_production() && !req.confirm_production {
            return Err(
                "Moving into a Production target requires explicit confirmProduction: true"
                    .to_owned(),
            );
        }

        let next_action = if let Some(action) = req.target_action {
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
            return Err("move requires a destination project, space, work, or ask".to_owned());
        };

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
        part.action = next_action;

        part.project = resolved_project
            .map(|p| p.path.clone())
            .or_else(|| resolved_ask.map(|a| a.project.clone()))
            .or_else(|| req.target_project.clone());
        part.project_label = resolved_project.map(|p| p.name.clone());
        part.space_id = resolved_space
            .map(|s| s.id.clone())
            .or_else(|| resolved_ask.and_then(|a| a.space_id.clone()))
            .or_else(|| req.target_space_id.clone());
        part.space_label = resolved_space.map(|s| s.name.clone());
        part.org_id = resolved_ask
            .and_then(|a| a.org_id.clone())
            .or_else(|| resolved_project.and_then(|p| p.org_id.clone()))
            .or_else(|| resolved_space.and_then(|s| s.org_id.clone()));
        part.org_label = part
            .org_id
            .as_deref()
            .and_then(|oid| directory.org_label_for(oid))
            .map(str::to_owned);
        part.target_work_id = req.target_work_id;
        part.target_ask_id = resolved_ask
            .map(|a| a.id.clone())
            .or_else(|| req.target_ask_id.clone());
        part.trust_tier = new_tier;
        part.grace_until_ms = None;
        part.chips.clear();
        part.blocked_reason = None;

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

    pub(crate) fn mark_moved(
        &self,
        receipt_id: &str,
        part_idx: u16,
        now_ms: u64,
        dispatched: DispatchedResult,
    ) -> Option<ThoughtReceiptView> {
        let mut book = self.book.locked();
        let rec = book.records.get_mut(receipt_id)?;
        let part = rec.view.parts.iter_mut().find(|p| p.part_idx == part_idx)?;
        part.state = ThoughtDispatchState::Moved;
        part.grace_until_ms = None;
        part.retract_until_ms = Some(now_ms.saturating_add(RETRACT_WINDOW_MS));
        if dispatched.agent_id.is_some() {
            part.target_agent_id = dispatched.agent_id;
        }
        if dispatched.work_id.is_some() {
            part.target_work_id = dispatched.work_id;
        }
        if dispatched.queued_message_id.is_some() {
            part.queued_message_id = dispatched.queued_message_id;
        }
        if let Some(payload) = dispatched.payload {
            rec.payloads.insert(part_idx, payload);
        }
        Some(rec.view.clone())
    }
}

/// Spawns a single non-blocking grace timer for a receipt that has `GraceHold` parts.
pub(crate) fn schedule_grace_flush(core: Arc<Core>, peer: Peer, receipt_id: String) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(GRACE_HOLD_MS)).await;
        let now_ms = epoch_ms();
        let due = core
            .intake()
            .receipts
            .take_due_grace_parts(&receipt_id, now_ms);
        for item in due {
            if let Ok(dispatched) = dispatch_part_live(
                &core,
                &peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await
            {
                core.intake().receipts.mark_dispatched(
                    &receipt_id,
                    item.part.part_idx,
                    epoch_ms(),
                    dispatched,
                );
            }
        }
    });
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
            let project = part
                .project
                .clone()
                .ok_or_else(|| "missing target project for chief routing".to_owned())?;
            let opened = chief::open(core, OpenChiefParams { project }).await?;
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
                work_id: None,
                queued_message_id: Some(msg_id),
            })
        }
        ThoughtAction::RouteSpaceChief => {
            let space = part
                .space_id
                .clone()
                .ok_or_else(|| "missing target space for space chief routing".to_owned())?;
            let opened = chief::open_space(core, OpenSpaceChiefParams { space }).await?;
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
                work_id: None,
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
                title,
                details: part.cleaned_segment.clone(),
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
                work_id: Some(card_id),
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
                work_id: None,
                queued_message_id: None,
            })
        }
        ThoughtAction::EscalateDisambiguate => Ok(DispatchedResult {
            payload: None,
            agent_id: None,
            work_id: None,
            queued_message_id: None,
        }),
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
    match req.action {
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
        ThoughtReceiptActionKind::SendNow => {
            let due = core.intake().receipts.prepare_send_now(
                &req.receipt_id,
                req.part_idx,
                req.confirm_production,
            )?;
            for item in due {
                let dispatched = dispatch_part_live(
                    core,
                    peer,
                    &item.part,
                    item.delivery,
                    &item.attachments,
                    &item.dump_id,
                )
                .await?;
                core.intake().receipts.mark_dispatched(
                    &req.receipt_id,
                    item.part.part_idx,
                    epoch_ms(),
                    dispatched,
                );
            }
            core.intake()
                .receipts
                .get_view(&req.receipt_id)
                .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into())
        }
        ThoughtReceiptActionKind::ConfirmChip => {
            let item = core.intake().receipts.prepare_confirm_chip(&req)?;
            let dispatched = dispatch_part_live(
                core,
                peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await?;
            core.intake()
                .receipts
                .mark_dispatched(&req.receipt_id, item.part.part_idx, epoch_ms(), dispatched)
                .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into())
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
            let dispatched = dispatch_part_live(
                core,
                peer,
                &item.part,
                item.delivery,
                &item.attachments,
                &item.dump_id,
            )
            .await?;
            core.intake()
                .receipts
                .mark_moved(&req.receipt_id, item.part.part_idx, epoch_ms(), dispatched)
                .ok_or_else(|| format!("unknown thought receipt '{}'", req.receipt_id).into())
        }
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
