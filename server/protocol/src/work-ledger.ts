import type {
  AccountEvent,
  WorkLedgerConflictDetail,
  WorkLedgerConflictError,
  WorkLedgerEvent,
  WorkLedgerEventAppendRequest,
  WorkLedgerEventAppendResponse,
  WorkLedgerEventId,
  WorkLedgerEventKind,
  WorkLedgerEventListResponse,
  WorkLedgerId,
  WorkLedgerInitialEventInput,
  WorkLedgerItem,
  WorkLedgerItemCreateRequest,
  WorkLedgerItemListResponse,
  WorkLedgerItemUpdateRequest,
  WorkLedgerStatus,
} from "../generated/types.ts";
import {
  workLedgerEventKindValues,
  workLedgerStatusValues,
} from "../generated/types.ts";

export type {
  WorkLedgerConflictDetail,
  WorkLedgerConflictError,
  WorkLedgerEvent,
  WorkLedgerEventAppendRequest,
  WorkLedgerEventAppendResponse,
  WorkLedgerEventId,
  WorkLedgerEventKind,
  WorkLedgerEventListResponse,
  WorkLedgerId,
  WorkLedgerInitialEventInput,
  WorkLedgerItem,
  WorkLedgerItemCreateRequest,
  WorkLedgerItemListResponse,
  WorkLedgerItemUpdateRequest,
  WorkLedgerStatus,
};

export { workLedgerEventKindValues, workLedgerStatusValues };

export const WORK_LEDGER_EVENT_TYPE = "work_ledger.changed" as const;

export const WORK_LEDGER_ACTIVE_STATUSES: readonly WorkLedgerStatus[] = [
  "open",
  "in_progress",
  "needs_you",
  "waiting",
];

export const WORK_LEDGER_TERMINAL_STATUSES: readonly WorkLedgerStatus[] = [
  "done",
  "cancelled",
];

export const WORK_LEDGER_ITEM_AAD_PREFIX = "sikemux-work-item|v1" as const;
export const WORK_LEDGER_EVENT_AAD_PREFIX = "sikemux-work-event|v1" as const;

const WORK_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

function assertAadSegment(value: string, label: string): void {
  if (value.length === 0) {
    throw new RangeError(`Work ledger AAD ${label} cannot be empty.`);
  }
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code === 0x7c || code <= 0x1f || code === 0x7f) {
      throw new RangeError(
        `Work ledger AAD ${label} cannot contain '|' or control characters.`,
      );
    }
  }
}

function assertPositiveInt(value: number, label: string): void {
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError(
      `Work ledger AAD ${label} must be a positive integer.`,
    );
  }
}

export function isWorkLedgerId(value: string): value is WorkLedgerId {
  return WORK_ID_RE.test(value);
}

export function isWorkLedgerEventId(value: string): value is WorkLedgerEventId {
  return WORK_ID_RE.test(value);
}

export function isWorkLedgerStatus(value: string): value is WorkLedgerStatus {
  return (workLedgerStatusValues as readonly string[]).includes(value);
}

export function buildWorkItemAad(params: {
  scopeId: string;
  epoch: number;
  workId: string;
  version: number;
}): string {
  assertAadSegment(params.scopeId, "scopeId");
  assertPositiveInt(params.epoch, "epoch");
  assertAadSegment(params.workId, "workId");
  assertPositiveInt(params.version, "version");
  return `${WORK_LEDGER_ITEM_AAD_PREFIX}|${params.scopeId}|${params.epoch}|${params.workId}|${params.version}`;
}

export function buildWorkEventAad(params: {
  scopeId: string;
  epoch: number;
  workId: string;
  eventId: string;
}): string {
  assertAadSegment(params.scopeId, "scopeId");
  assertPositiveInt(params.epoch, "epoch");
  assertAadSegment(params.workId, "workId");
  assertAadSegment(params.eventId, "eventId");
  return `${WORK_LEDGER_EVENT_AAD_PREFIX}|${params.scopeId}|${params.epoch}|${params.workId}|${params.eventId}`;
}

export interface WorkLedgerEventMeta {
  scopeId: string;
  workVersion: number;
  latestEventSeq: number;
  workStatus: WorkLedgerStatus;
  actorUserId: string;
  actorDeviceId: string | null;
}

export interface WorkLedgerSyncReceipt {
  eventId: number;
  at: string;
  workId: WorkLedgerId;
  scopeId: string;
  version: number;
  eventSeq: number;
  status: WorkLedgerStatus;
}

export function parseWorkLedgerSyncReceipt(
  event: AccountEvent,
): WorkLedgerSyncReceipt | null {
  if (event.type !== WORK_LEDGER_EVENT_TYPE) return null;
  if (
    !event.workId ||
    !event.workScopeId ||
    typeof event.workVersion !== "number" ||
    !Number.isSafeInteger(event.workVersion) ||
    event.workVersion < 1 ||
    typeof event.workEventSeq !== "number" ||
    !Number.isSafeInteger(event.workEventSeq) ||
    event.workEventSeq < 0 ||
    !event.workStatus ||
    !isWorkLedgerStatus(event.workStatus)
  ) {
    return null;
  }
  return {
    eventId: event.id,
    at: event.at,
    workId: event.workId,
    scopeId: event.workScopeId,
    version: event.workVersion,
    eventSeq: event.workEventSeq,
    status: event.workStatus,
  };
}
