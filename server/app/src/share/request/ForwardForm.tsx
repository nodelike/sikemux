import { IconCheck, IconCopy } from "@shared/ui/Icons";
import { type FormEvent, useEffect, useRef, useState } from "react";

import { config } from "../../config.ts";
import {
  type DecryptedExternalRequestView,
  ExternalRequestClientError,
  forwardExternalRequestLink,
} from "../requestClient.ts";
import type { Forwarded } from "./Composer.tsx";
import { splitName } from "./words.ts";

const NOTE_CAP = 2000;
const PASSCODE_LEAST = 4;

/** Makes the next person's link. The key goes along in this browser, never through the server. */
export function ForwardForm({
  view,
  link,
  passcode,
  name,
  draft,
  onCancel,
  onGone,
  onForwarded,
}: {
  view: DecryptedExternalRequestView;
  link: { token: string; key: string | null };
  passcode?: string;
  name: string;
  /** What was written but not sent, which making the link leaves behind. */
  draft: { text: boolean; files: number };
  onCancel?: () => void;
  /** The server says this link can no longer be forwarded. */
  onGone: () => Promise<void>;
  onForwarded: (forwarded: Forwarded) => void;
}) {
  const [to, setTo] = useState("");
  const [code, setCode] = useState("");
  const [note, setNote] = useState("");
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState("");
  const toField = useRef<HTMLInputElement>(null);
  const codeField = useRef<HTMLInputElement>(null);
  const noTo = tried && !to.trim();
  const shortCode = tried && code !== "" && code.length < PASSCODE_LEAST;
  const unsent = draft.text || draft.files > 0;

  useEffect(() => {
    if (onCancel) toField.current?.focus();
    // Only the form's own opening moves the focus.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function make(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    setTried(true);
    if (!to.trim()) return toField.current?.focus();
    if (code && code.length < PASSCODE_LEAST) return codeField.current?.focus();
    setBusy(true);
    setFailed("");
    try {
      const made = await forwardExternalRequestLink(
        config.apiUrl,
        link,
        view.rootRequestId,
        {
          recipientLabel: to.trim(),
          ...(name.trim() ? { actorName: name.trim() } : {}),
          ...(note.trim() ? { note: note.trim() } : {}),
          ...(passcode ? { passcode } : {}),
          ...(code ? { newPasscode: code } : {}),
          e2ee: view.e2ee,
        },
      );
      onForwarded({ to: to.trim(), link: made, newPasscode: code !== "" });
    } catch (error) {
      setBusy(false);
      const refusal = error instanceof ExternalRequestClientError;
      setFailed(
        refusal && error.status === 429
          ? "Too many tries. Wait a minute and try again."
          : "The link wasn’t made. Check your connection and try again.",
      );
      if (refusal && [403, 404, 409, 410].includes(error.status))
        await onGone();
    }
  }

  const left = [
    draft.text ? "a message" : "",
    draft.files > 1 ? `${draft.files} files` : draft.files ? "a file" : "",
  ]
    .filter(Boolean)
    .join(" and ");
  return (
    <form
      className="rq-composer"
      noValidate
      onSubmit={(event) => void make(event)}
      onKeyDown={(event) => {
        if (event.key !== "Escape" || !onCancel || busy) return;
        event.stopPropagation();
        onCancel();
      }}
    >
      {failed ? (
        <p className="rq-alert" role="alert">
          {failed}
        </p>
      ) : null}
      <div className="rq-box">
        <label className="rq-line">
          <span>To</span>
          <input
            ref={toField}
            value={to}
            maxLength={120}
            placeholder="Name, team or company"
            autoComplete="off"
            readOnly={busy}
            aria-invalid={noTo || undefined}
            aria-describedby={noTo ? "rq-no-to" : undefined}
            onChange={(event) => setTo(event.target.value)}
          />
        </label>
        {noTo ? (
          <p className="rq-field-bad" id="rq-no-to" role="alert">
            Say who this is for.
          </p>
        ) : null}
        <label className="rq-line">
          <span>Passcode</span>
          <input
            ref={codeField}
            value={code}
            maxLength={64}
            placeholder={
              view.passcodeRequired
                ? "Same as now, or set a new one"
                : "Optional"
            }
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            readOnly={busy}
            aria-invalid={shortCode || undefined}
            aria-describedby={shortCode ? "rq-short-code" : undefined}
            onChange={(event) => setCode(event.target.value)}
          />
        </label>
        {shortCode ? (
          <p className="rq-field-bad" id="rq-short-code" role="alert">
            Use at least {PASSCODE_LEAST} characters.
          </p>
        ) : null}
        <div className="rq-grow rq-note" data-value={note}>
          <textarea
            rows={1}
            maxLength={NOTE_CAP}
            aria-label="Add a note"
            placeholder="Add a note"
            value={note}
            readOnly={busy}
            onChange={(event) => setNote(event.target.value)}
          />
        </div>
        <p className="rq-say">
          You’ll get a new link to send them, and yours will stop working.
        </p>
        {unsent ? (
          <p className="rq-warn">
            You have {left} here that you haven’t sent. Making the link discards{" "}
            {draft.text && draft.files > 0
              ? "them"
              : draft.files > 1
                ? "them"
                : "it"}
            .
          </p>
        ) : null}
        <div className="rq-bar">
          <span className="rq-gap" />
          {onCancel ? (
            <button
              type="button"
              className="rq-btn text"
              disabled={busy}
              onClick={onCancel}
            >
              {unsent ? "Go back" : "Cancel"}
            </button>
          ) : null}
          <button type="submit" className="rq-btn solid" disabled={busy}>
            {busy ? "Making…" : unsent ? "Discard and make link" : "Make link"}
          </button>
        </div>
      </div>
    </form>
  );
}

/** The new link, shown the one time this browser has it. */
export function ForwardedLink({
  to,
  link,
  newPasscode,
  view,
}: Forwarded & { view: DecryptedExternalRequestView }) {
  const [copied, setCopied] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);

  useEffect(() => heading.current?.focus(), []);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);

  async function copy() {
    try {
      await navigator.clipboard.writeText(link.shareUrl);
      setCopied(true);
    } catch {
      field.current?.select();
    }
  }

  const code = newPasscode
    ? " They’ll need the new passcode."
    : view.passcodeRequired
      ? " They’ll need the same passcode as you."
      : "";
  return (
    <div className="rq-composer">
      <div className="rq-box rq-made">
        <h2 ref={heading} tabIndex={-1}>
          Send this link to {splitName(to)[0]}
        </h2>
        <p>
          Copy it now. It’s shown only once, and we don’t send it for you.{code}
        </p>
        <div className="rq-url">
          <input
            ref={field}
            readOnly
            aria-label="New link"
            value={link.shareUrl}
            onFocus={(event) => event.target.select()}
          />
          <button
            type="button"
            className="rq-btn solid"
            onClick={() => void copy()}
          >
            {copied ? <IconCheck size={14} /> : <IconCopy size={14} />}
            <span aria-live="polite">{copied ? "Copied" : "Copy"}</span>
          </button>
        </div>
        <p className="rq-small">Your own link no longer works.</p>
      </div>
    </div>
  );
}
