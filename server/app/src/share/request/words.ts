import type { ExternalRequestAction } from "@sikemux/protocol";

import type { DecryptedExternalRequestView } from "../requestClient.ts";

export type Decision = "approve" | "request_changes";

export const DECISIONS: Record<
  Decision,
  { label: string; status: DecryptedExternalRequestView["status"] }
> = {
  approve: { label: "Approve", status: "approved" },
  request_changes: { label: "Request changes", status: "changes_requested" },
};

const DAY = 86_400_000;

/** `Mon 4 Jan, 11:30 GMT`, in the reader's own zone, with the year only when it is far off. */
export function when(iso: string): string {
  const at = new Date(iso);
  const far = Math.abs(at.getTime() - Date.now()) > 150 * DAY;
  const day = new Intl.DateTimeFormat("en-GB", {
    weekday: "short",
    day: "numeric",
    month: "short",
    ...(far ? { year: "numeric" } : {}),
  }).format(at);
  const time = new Intl.DateTimeFormat("en-GB", {
    hour: "2-digit",
    minute: "2-digit",
    timeZoneName: "short",
  }).format(at);
  return `${day.replace(",", "")}, ${time}`;
}

export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  const megabytes = bytes / 1024 / 1024;
  return `${megabytes.toFixed(megabytes < 10 ? 1 : 0).replace(/\.0$/, "")} MB`;
}

export function countdown(milliseconds: number): string {
  const seconds = Math.max(0, Math.ceil(milliseconds / 1000));
  const two = (part: number) => String(part).padStart(2, "0");
  const minutes = Math.floor(seconds / 60);
  return minutes < 60
    ? `${minutes}:${two(seconds % 60)}`
    : `${Math.floor(minutes / 60)}:${two(minutes % 60)}:${two(seconds % 60)}`;
}

/** What this link can still be used for. */
export function permissions(view: DecryptedExternalRequestView) {
  const allowed = new Set<ExternalRequestAction>(view.allowedActions);
  const open = view.canRespond === true;
  const decisions = (["request_changes", "approve"] as const).filter((each) =>
    allowed.has(each),
  );
  return {
    /** Decisions left to make: the one that already stands is not offered again. */
    decisions: decisions.filter(
      (each) => open && DECISIONS[each].status !== view.status,
    ),
    reply: open && allowed.has("reply"),
    upload: open && allowed.has("upload") && (view.remainingUploads ?? 0) > 0,
    forward: view.canForward === true,
    decides: decisions.length > 0,
    takesFiles: allowed.has("upload"),
    passesOn: allowed.has("forward"),
    replies: allowed.has("reply"),
    both: decisions.length === 2,
    once: view.responsePolicy === "single_use",
  };
}

export function questionOf(view: DecryptedExternalRequestView): string {
  if (view.question) return view.question;
  const may = permissions(view);
  const allowed = new Set(view.allowedActions);
  if (may.both) return "Approve this, or request changes.";
  if (allowed.has("approve")) return "Approve this if you’re happy with it.";
  if (allowed.has("request_changes"))
    return "Request changes if anything should be different.";
  if (may.takesFiles) return "Send a file with this link.";
  if (may.replies) return "Reply in the thread.";
  return "Forward this to the right person.";
}

export function dueLine(view: DecryptedExternalRequestView): string {
  const may = permissions(view);
  const lead = may.decides || may.takesFiles ? "Due" : "Open until";
  const more = !may.decides
    ? ""
    : may.once
      ? ". You can answer once."
      : may.both
        ? ". You can change it later."
        : "";
  return `${lead} ${when(view.expiresAt)}${more}`;
}

/** What is still possible after a decision. */
export function afterDecision(view: DecryptedExternalRequestView): string {
  const may = permissions(view);
  if (may.decisions.length > 0) return "You can still change this.";
  return may.once ? "This answer is final." : "";
}

export function lastDecision(view: DecryptedExternalRequestView) {
  return view.responses?.findLast(
    ({ action }) => action === "approve" || action === "request_changes",
  );
}

/** `Approved by Dana Whitfield`, once this has been answered. */
export function outcomeOf(view: DecryptedExternalRequestView): string | null {
  const decision = lastDecision(view);
  if (!decision || view.status === "pending") return null;
  return `${view.status === "approved" ? "Approved" : "Changes requested"} by ${decision.actorName ?? "a guest"}`;
}

/** Who this link was meant for. Under encryption a forwarded one still opens on the first person's name. */
export function invited(
  view: DecryptedExternalRequestView,
): string | undefined {
  const passed = view.responses?.findLast(({ action }) => action === "forward");
  return passed ? passed.forwardedToLabel : view.recipientLabel;
}

/** Splits `Dana Whitfield, Acme Legal` into the person and where they are from. */
export function splitName(label: string): [name: string, from: string] {
  const at = label.indexOf(",");
  return at < 0
    ? [label, ""]
    : [label.slice(0, at).trim(), label.slice(at + 1).trim()];
}

export function initials(label: string): string {
  return splitName(label)[0]
    .replace(/^(Dr|Mr|Mrs|Ms|Mx|Prof)\.? /, "")
    .split(/\s+/)
    .slice(0, 2)
    .map((word) => [...word][0] ?? "")
    .join("")
    .toUpperCase();
}
