import type {
  TriggerKind,
  TriggerMisfirePolicy,
  TriggerScheduleSpec,
} from "@sikemux/protocol";

export const DEFAULT_MAX_CATCH_UP = 5;
export const DEFAULT_SKIP_GRACE_MS = 60_000;
const MIN_EVERY_SECONDS = 60;
const MAX_EVERY_SECONDS = 31_622_400;
const MAX_CRON_SEARCH_DAYS = 366 * 4;

const WEEKDAY_MAP: Record<string, number> = {
  Sun: 0,
  Mon: 1,
  Tue: 2,
  Wed: 3,
  Thu: 4,
  Fri: 5,
  Sat: 6,
};

const formatterCache = new Map<string, Intl.DateTimeFormat>();

function getFormatter(timeZone: string): Intl.DateTimeFormat {
  let fmt = formatterCache.get(timeZone);
  if (!fmt) {
    fmt = new Intl.DateTimeFormat("en-US", {
      timeZone,
      hourCycle: "h23",
      weekday: "short",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
    if (formatterCache.size < 512) formatterCache.set(timeZone, fmt);
  }
  return fmt;
}

export interface ZonedParts {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  second: number;
  weekday: number;
}

/** Rejects empty, host-relative, or unrecognized timezones; only explicit IANA names pass. */
export function isValidTimeZone(timeZone: string): boolean {
  if (!timeZone || timeZone.length > 128) return false;
  if (
    timeZone === "Host" ||
    timeZone === "local" ||
    timeZone === "Local" ||
    timeZone === "system"
  ) {
    return false;
  }
  // Reject bare numeric offsets like "+05:30"; require IANA identifiers (e.g. UTC, Asia/Kolkata).
  if (/^[+-]\d/.test(timeZone)) return false;
  try {
    getFormatter(timeZone);
    return true;
  } catch {
    return false;
  }
}

export function zonedParts(ms: number, timeZone: string): ZonedParts {
  const parts = getFormatter(timeZone).formatToParts(new Date(ms));
  let year = 0;
  let month = 1;
  let day = 1;
  let hour = 0;
  let minute = 0;
  let second = 0;
  let weekday = 0;
  for (const part of parts) {
    switch (part.type) {
      case "year":
        year = Number(part.value);
        break;
      case "month":
        month = Number(part.value);
        break;
      case "day":
        day = Number(part.value);
        break;
      case "hour":
        hour = Number(part.value) % 24;
        break;
      case "minute":
        minute = Number(part.value);
        break;
      case "second":
        second = Number(part.value);
        break;
      case "weekday":
        weekday = WEEKDAY_MAP[part.value] ?? 0;
        break;
    }
  }
  return { year, month, day, hour, minute, second, weekday };
}

function tzOffsetMs(ms: number, timeZone: string): number {
  const p = zonedParts(ms, timeZone);
  const asUtc = Date.UTC(
    p.year,
    p.month - 1,
    p.day,
    p.hour,
    p.minute,
    p.second,
  );
  return asUtc - Math.floor(ms / 1000) * 1000;
}

/**
 * Resolves a local wall-clock date/time in an IANA timezone to a UTC epoch timestamp.
 * - Fall-back repeated hour: returns the earlier (first) occurrence.
 * - Spring-forward DST gap: shifts forward across the gap using the pre-transition offset.
 */
export function zonedLocalToUtcMs(
  year: number,
  month: number,
  day: number,
  hour: number,
  minute: number,
  timeZone: string,
): number {
  const guess = Date.UTC(year, month - 1, day, hour, minute, 0, 0);
  const t0 = guess - tzOffsetMs(guess, timeZone);
  const probes = [t0 - 3 * 3_600_000, t0, t0 + 3 * 3_600_000];
  const candidates = [
    ...new Set(probes.map((p) => guess - tzOffsetMs(p, timeZone))),
  ].sort((a, b) => a - b);
  for (const cand of candidates) {
    const p = zonedParts(cand, timeZone);
    if (
      p.year === year &&
      p.month === month &&
      p.day === day &&
      p.hour === hour &&
      p.minute === minute
    ) {
      return cand;
    }
  }
  // Spring-forward gap: use the pre-transition offset so the wall time advances past the gap.
  return guess - tzOffsetMs(t0 - 3 * 3_600_000, timeZone);
}

interface ParsedCron {
  minutes: Set<number>;
  hours: Set<number>;
  daysOfMonth: Set<number>;
  months: Set<number>;
  daysOfWeek: Set<number>;
  domWildcard: boolean;
  dowWildcard: boolean;
}

function parseCronField(
  field: string,
  min: number,
  max: number,
  normalize?: (value: number) => number,
): Set<number> | null {
  const out = new Set<number>();
  const parts = field.split(",");
  if (parts.length === 0) return null;
  for (const raw of parts) {
    if (!raw) return null;
    const [rangePart, stepPart, extra] = raw.split("/");
    if (extra !== undefined || !rangePart) return null;
    const step = stepPart !== undefined ? Number(stepPart) : 1;
    if (!Number.isInteger(step) || step < 1) return null;
    let start: number;
    let end: number;
    if (rangePart === "*") {
      start = min;
      end = max;
    } else if (rangePart.includes("-")) {
      const [s, e, bad] = rangePart.split("-");
      if (bad !== undefined || !s || !e) return null;
      start = Number(s);
      end = Number(e);
      if (!Number.isInteger(start) || !Number.isInteger(end)) return null;
      if (start < min || end > max || start > end) return null;
    } else {
      start = Number(rangePart);
      if (!Number.isInteger(start) || start < min || start > max) return null;
      end = stepPart !== undefined ? max : start;
    }
    for (let v = start; v <= end; v += step) {
      out.add(normalize ? normalize(v) : v);
    }
  }
  return out.size > 0 ? out : null;
}

export function parseCron(expression: string): ParsedCron | null {
  const fields = expression.trim().split(/\s+/);
  if (fields.length !== 5) return null;
  const [minF, hourF, domF, monF, dowF] = fields as [
    string,
    string,
    string,
    string,
    string,
  ];
  const minutes = parseCronField(minF, 0, 59);
  const hours = parseCronField(hourF, 0, 23);
  const daysOfMonth = parseCronField(domF, 1, 31);
  const months = parseCronField(monF, 1, 12);
  const daysOfWeek = parseCronField(dowF, 0, 7, (v) => (v === 7 ? 0 : v));
  if (!minutes || !hours || !daysOfMonth || !months || !daysOfWeek) return null;
  return {
    minutes,
    hours,
    daysOfMonth,
    months,
    daysOfWeek,
    domWildcard: domF === "*",
    dowWildcard: dowF === "*",
  };
}

export function isScheduledKind(kind: TriggerKind): boolean {
  return kind === "once" || kind === "daily" || kind === "every";
}

export function validateScheduleSpec(
  kind: TriggerKind,
  spec: TriggerScheduleSpec,
  timezone: string,
): string | null {
  if (!isValidTimeZone(timezone)) {
    return `Invalid IANA timezone: ${timezone}`;
  }
  if (kind === "once") {
    if (
      spec.atMs === undefined ||
      !Number.isInteger(spec.atMs) ||
      spec.atMs < 0
    ) {
      return "A 'once' trigger requires a non-negative integer scheduleSpec.atMs.";
    }
    return null;
  }
  if (kind === "every") {
    if (
      spec.seconds === undefined ||
      !Number.isInteger(spec.seconds) ||
      spec.seconds < MIN_EVERY_SECONDS ||
      spec.seconds > MAX_EVERY_SECONDS
    ) {
      return `An 'every' trigger requires scheduleSpec.seconds between ${MIN_EVERY_SECONDS} and ${MAX_EVERY_SECONDS}.`;
    }
    if (
      spec.anchorMs !== undefined &&
      (!Number.isInteger(spec.anchorMs) || spec.anchorMs < 0)
    ) {
      return "scheduleSpec.anchorMs must be a non-negative integer.";
    }
    return null;
  }
  if (kind === "daily") {
    if (spec.cron !== undefined) {
      if (!parseCron(spec.cron)) {
        return `Invalid 5-field cron expression: ${spec.cron}`;
      }
      return null;
    }
    if (
      spec.minute === undefined ||
      !Number.isInteger(spec.minute) ||
      spec.minute < 0 ||
      spec.minute > 1439
    ) {
      return "A 'daily' trigger requires scheduleSpec.minute (0..1439) or a valid 5-field scheduleSpec.cron.";
    }
    if (spec.weekdays !== undefined) {
      if (spec.weekdays.length === 0) {
        return "scheduleSpec.weekdays cannot be empty when provided.";
      }
      for (const day of spec.weekdays) {
        if (!Number.isInteger(day) || day < 0 || day > 6) {
          return "scheduleSpec.weekdays entries must be integers 0..6 (Sun..Sat).";
        }
      }
    }
    return null;
  }
  return null;
}

function nextCronFireAt(
  cron: ParsedCron,
  timezone: string,
  afterMs: number,
  inclusive: boolean,
): number | null {
  const start = zonedParts(afterMs, timezone);
  const sortedHours = [...cron.hours].sort((a, b) => a - b);
  const sortedMinutes = [...cron.minutes].sort((a, b) => a - b);
  const baseDateUtc = Date.UTC(start.year, start.month - 1, start.day);

  for (let dayOffset = -1; dayOffset <= MAX_CRON_SEARCH_DAYS; dayOffset++) {
    const d = new Date(baseDateUtc + dayOffset * 86_400_000);
    const year = d.getUTCFullYear();
    const month = d.getUTCMonth() + 1;
    const day = d.getUTCDate();
    if (!cron.months.has(month)) continue;
    const dow = d.getUTCDay();
    const domMatch = cron.daysOfMonth.has(day);
    const dowMatch = cron.daysOfWeek.has(dow);
    const dayMatches =
      cron.domWildcard && cron.dowWildcard
        ? true
        : cron.domWildcard
          ? dowMatch
          : cron.dowWildcard
            ? domMatch
            : domMatch || dowMatch;
    if (!dayMatches) continue;

    for (const hour of sortedHours) {
      for (const minute of sortedMinutes) {
        const cand = zonedLocalToUtcMs(
          year,
          month,
          day,
          hour,
          minute,
          timezone,
        );
        if (inclusive ? cand >= afterMs : cand > afterMs) {
          return cand;
        }
      }
    }
  }
  return null;
}

/**
 * Computes the next UTC epoch ms when a scheduled trigger should fire.
 * When `inclusive` is false (default), returns strictly `> afterMs`.
 */
export function computeNextFireAt(
  kind: TriggerKind,
  spec: TriggerScheduleSpec,
  timezone: string,
  afterMs: number,
  inclusive = false,
): number | null {
  if (!isScheduledKind(kind) || !isValidTimeZone(timezone)) return null;

  if (kind === "once") {
    if (spec.atMs === undefined) return null;
    if (inclusive ? spec.atMs >= afterMs : spec.atMs > afterMs) {
      return spec.atMs;
    }
    return null;
  }

  if (kind === "every") {
    if (spec.seconds === undefined || spec.seconds < MIN_EVERY_SECONDS) {
      return null;
    }
    const periodMs = spec.seconds * 1000;
    const anchor = spec.anchorMs ?? afterMs;
    if (afterMs < anchor) return anchor;
    if (inclusive && (afterMs - anchor) % periodMs === 0) return afterMs;
    const steps = Math.floor((afterMs - anchor) / periodMs) + 1;
    return anchor + steps * periodMs;
  }

  // kind === "daily"
  if (spec.cron !== undefined) {
    const parsed = parseCron(spec.cron);
    return parsed ? nextCronFireAt(parsed, timezone, afterMs, inclusive) : null;
  }

  if (spec.minute === undefined) return null;
  const hour = Math.floor(spec.minute / 60);
  const minute = spec.minute % 60;
  const weekdays =
    spec.weekdays && spec.weekdays.length > 0 ? new Set(spec.weekdays) : null;

  const start = zonedParts(afterMs, timezone);
  const baseDateUtc = Date.UTC(start.year, start.month - 1, start.day);
  for (let dayOffset = -1; dayOffset <= 10; dayOffset++) {
    const d = new Date(baseDateUtc + dayOffset * 86_400_000);
    const year = d.getUTCFullYear();
    const month = d.getUTCMonth() + 1;
    const day = d.getUTCDate();
    if (weekdays && !weekdays.has(d.getUTCDay())) continue;
    const cand = zonedLocalToUtcMs(year, month, day, hour, minute, timezone);
    if (inclusive ? cand >= afterMs : cand > afterMs) {
      return cand;
    }
  }
  return null;
}

export interface MisfireInput {
  kind: TriggerKind;
  scheduleSpec: TriggerScheduleSpec;
  timezone: string;
  misfirePolicy: TriggerMisfirePolicy;
  nextFireAtMs: number;
}

export interface MisfireResult {
  dueSlotsMs: number[];
  nextFireAtMs: number | null;
  disableAfter: boolean;
}

export interface MisfireOptions {
  maxCatchUp?: number;
  skipGraceMs?: number;
}

function collectRecentDueSlots(
  kind: TriggerKind,
  spec: TriggerScheduleSpec,
  timezone: string,
  firstDueMs: number,
  nowMs: number,
  limit: number,
): number[] {
  if (firstDueMs > nowMs) return [];
  if (kind === "every" && spec.seconds && spec.seconds >= MIN_EVERY_SECONDS) {
    const periodMs = spec.seconds * 1000;
    const count = Math.floor((nowMs - firstDueMs) / periodMs) + 1;
    const take = Math.min(count, limit);
    const startIndex = count - take;
    const slots: number[] = [];
    for (let i = startIndex; i < count; i++) {
      slots.push(firstDueMs + i * periodMs);
    }
    return slots;
  }

  // Fast-forward long-dormant daily schedules so collection stays bounded in O(days).
  let cursor = firstDueMs;
  const maxWindowDays = Math.max(14, limit * 8);
  const windowStart = nowMs - maxWindowDays * 86_400_000;
  if (kind === "daily" && !spec.cron && cursor < windowStart) {
    const jumped = computeNextFireAt(kind, spec, timezone, windowStart, true);
    if (jumped !== null && jumped <= nowMs) cursor = jumped;
  }

  const ring: number[] = [];
  let safety = 0;
  while (cursor <= nowMs && safety < 2048) {
    ring.push(cursor);
    if (ring.length > limit) ring.shift();
    const next = computeNextFireAt(kind, spec, timezone, cursor, false);
    if (next === null || next <= cursor) break;
    cursor = next;
    safety++;
  }
  return ring;
}

export function evaluateMisfire(
  input: MisfireInput,
  nowMs: number,
  opts?: MisfireOptions,
): MisfireResult {
  const maxCatchUp = opts?.maxCatchUp ?? DEFAULT_MAX_CATCH_UP;
  const skipGraceMs = opts?.skipGraceMs ?? DEFAULT_SKIP_GRACE_MS;

  if (input.nextFireAtMs > nowMs) {
    return {
      dueSlotsMs: [],
      nextFireAtMs: input.nextFireAtMs,
      disableAfter: false,
    };
  }

  if (input.kind === "once") {
    const overdue = nowMs - input.nextFireAtMs > skipGraceMs;
    if (input.misfirePolicy === "skip" && overdue) {
      return { dueSlotsMs: [], nextFireAtMs: null, disableAfter: true };
    }
    return {
      dueSlotsMs: [input.nextFireAtMs],
      nextFireAtMs: null,
      disableAfter: true,
    };
  }

  const futureNext = computeNextFireAt(
    input.kind,
    input.scheduleSpec,
    input.timezone,
    nowMs,
    false,
  );

  if (input.misfirePolicy === "fire_once") {
    const recent = collectRecentDueSlots(
      input.kind,
      input.scheduleSpec,
      input.timezone,
      input.nextFireAtMs,
      nowMs,
      1,
    );
    return {
      dueSlotsMs: recent.length > 0 ? recent : [input.nextFireAtMs],
      nextFireAtMs: futureNext,
      disableAfter: futureNext === null,
    };
  }

  if (input.misfirePolicy === "skip") {
    const recent = collectRecentDueSlots(
      input.kind,
      input.scheduleSpec,
      input.timezone,
      input.nextFireAtMs,
      nowMs,
      1,
    );
    const latest = recent[recent.length - 1] ?? input.nextFireAtMs;
    const withinGrace = nowMs - latest <= skipGraceMs;
    return {
      dueSlotsMs: withinGrace ? [latest] : [],
      nextFireAtMs: futureNext,
      disableAfter: futureNext === null,
    };
  }

  // catch_up_bounded
  const slots = collectRecentDueSlots(
    input.kind,
    input.scheduleSpec,
    input.timezone,
    input.nextFireAtMs,
    nowMs,
    maxCatchUp,
  );
  return {
    dueSlotsMs: slots.length > 0 ? slots : [input.nextFireAtMs],
    nextFireAtMs: futureNext,
    disableAfter: futureNext === null,
  };
}

/** Deterministic idempotency key shared between the cloud ticker and core's offline Wake loop. */
export function scheduleIdempotencyKey(
  triggerId: string,
  dueAtMs: number,
): string {
  return `sched:${triggerId}:${dueAtMs}`;
}
