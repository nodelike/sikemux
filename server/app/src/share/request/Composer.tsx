import {
  IconClose,
  IconForward,
  IconPaperclip,
  IconPencil,
} from "@shared/ui/Icons";
import {
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
  useEffect,
  useRef,
  useState,
} from "react";

import { config } from "../../config.ts";
import { iconForName } from "../reader/fileKinds.ts";
import {
  type DecryptedExternalRequestView,
  ExternalRequestClientError,
  type ForwardedRequestLinkResult,
  submitExternalRequestResponse,
} from "../requestClient.ts";
import { FileChip } from "./FileChip.tsx";
import { ForwardForm, ForwardedLink } from "./ForwardForm.tsx";
import {
  afterDecision,
  type Decision,
  DECISIONS,
  fileSize,
  lastDecision,
  permissions,
} from "./words.ts";

const TEXT_CAP = 8192;
const FILES_PER_SEND = 5;
const mac = /Mac|iPhone|iPad/.test(navigator.userAgent);

type Draft = { id: number; file: File };
type Refused = { id: number; name: string; why: string };
export type Forwarded = {
  to: string;
  link: ForwardedRequestLinkResult;
  newPasscode: boolean;
};

let nextId = 0;

/** Why there is nothing left to write. */
function closedLine(view: DecryptedExternalRequestView): string {
  const may = permissions(view);
  const decision = lastDecision(view);
  if (decision && view.status !== "pending") {
    const by = decision.actorName ?? "a guest";
    return `${view.status === "approved" ? "Approved" : "Changes requested"} by ${by}. ${afterDecision(view)}`.trim();
  }
  if (view.responses?.some(({ authorRole }) => authorRole === "recipient")) {
    if (may.takesFiles && view.canRespond && view.remainingUploads === 0)
      return view.maxUploads === 1
        ? "This link takes one file, and it has been sent."
        : `All ${view.maxUploads} files this link can take have been sent.`;
    if (may.once)
      return "Your answer has been sent. There’s nothing more to do here.";
  }
  if (!view.canRespond) return "No more replies can be sent with this link.";
  if (may.takesFiles) return "This link can’t take any files.";
  return may.passesOn
    ? "This link can’t be passed on again."
    : "There’s nothing to answer here.";
}

function failure(error: unknown): string {
  if (error instanceof ExternalRequestClientError) {
    if (error.status === 429)
      return "Too many messages at once. Wait a minute and try again.";
    if (error.status === 413)
      return "That’s too much to send at once. Take out a file and try again.";
  }
  return "That wasn’t sent. Check your connection and try again.";
}

function carriesFiles(event: DragEvent): boolean {
  return event.dataTransfer.types.includes("Files");
}

export function Composer({
  view,
  link,
  passcode,
  name,
  forwarded,
  onName,
  onSent,
  onForwarded,
}: {
  view: DecryptedExternalRequestView;
  link: { token: string; key: string | null };
  passcode?: string;
  name: string;
  forwarded: Forwarded | null;
  onName: (name: string) => void;
  /** Reads the request again after something was sent or refused. */
  onSent: (accepted: boolean) => Promise<void>;
  onForwarded: (forwarded: Forwarded) => void;
}) {
  const may = permissions(view);
  const writable = may.decisions.length > 0 || may.reply || may.upload;
  const [forwarding, setForwarding] = useState(false);
  const [text, setText] = useState("");
  const [files, setFiles] = useState<Draft[]>([]);
  const [refused, setRefused] = useState<Refused[]>([]);
  const [armed, setArmed] = useState<Decision | null>(null);
  const [sending, setSending] = useState<string | null>(null);
  const [said, setSaid] = useState<{ text: string; bad?: boolean } | null>(
    null,
  );
  const [beaten, setBeaten] = useState(false);
  const [over, setOver] = useState(false);
  const field = useRef<HTMLTextAreaElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const forwardButton = useRef<HTMLButtonElement>(null);
  const busy = sending !== null;

  const wasForwarding = useRef(false);
  useEffect(() => {
    if (wasForwarding.current && !forwarding) forwardButton.current?.focus();
    wasForwarding.current = forwarding;
  }, [forwarding]);

  if (forwarded) return <ForwardedLink {...forwarded} view={view} />;

  if (forwarding || (!writable && may.forward))
    return (
      <ForwardForm
        view={view}
        link={link}
        passcode={passcode}
        name={name}
        draft={{ text: text.trim() !== "", files: files.length }}
        onCancel={writable ? () => setForwarding(false) : undefined}
        onGone={() => onSent(false)}
        onForwarded={onForwarded}
      />
    );

  if (!writable)
    return (
      <p className="rq-shut" role="status">
        {beaten
          ? "This was already answered in another tab, or by someone else with this link."
          : closedLine(view)}
      </p>
    );

  const perFile = view.maxUploadBytes ?? 10 * 1024 * 1024;
  const left = view.remainingUploads ?? 0;
  const attach = may.upload && armed !== "approve";

  function add(picked: Iterable<File>) {
    if (!attach || busy) return;
    const kept = [...files];
    const bad: Refused[] = [];
    for (const file of picked) {
      const refuse = (why: string) =>
        bad.push({ id: nextId++, name: file.name, why });
      if (file.size === 0) refuse("is empty, so it won’t be sent.");
      else if (file.size > perFile)
        refuse(`is over the limit of ${fileSize(perFile)} for each file.`);
      else if (kept.length >= left)
        refuse(
          `won’t fit. This link takes ${view.maxUploads} ${view.maxUploads === 1 ? "file" : "files"} in all.`,
        );
      else if (kept.length >= FILES_PER_SEND)
        refuse(`won’t fit. You can send ${FILES_PER_SEND} files at a time.`);
      else kept.push({ id: nextId++, file });
    }
    setFiles(kept);
    setRefused(bad);
    setSaid(null);
    field.current?.focus();
  }

  async function send(action: Decision | "reply" | "upload") {
    if (busy) return;
    const words = text.trim();
    const empty = words === "" && files.length === 0;
    if (action === "approve" || action === "request_changes") {
      const nothingSaid = action === "request_changes" && empty;
      if (armed !== action && (may.once || nothingSaid)) {
        setArmed(action);
        setSaid(null);
        field.current?.focus();
        return;
      }
      if (nothingSaid) {
        setSaid({
          text: may.upload
            ? "Say what should change, or attach a file."
            : "Say what should change.",
          bad: true,
        });
        field.current?.focus();
        return;
      }
    } else if (action === "upload" ? files.length === 0 : empty) {
      if (action === "upload") picker.current?.click();
      else field.current?.focus();
      return;
    }
    setSending(action);
    setSaid(null);
    setRefused([]);
    try {
      await submitExternalRequestResponse(
        config.apiUrl,
        link,
        view.rootRequestId,
        {
          action,
          ...(name.trim() ? { actorName: name.trim() } : {}),
          ...(words ? { text: words } : {}),
          ...(files.length > 0
            ? {
                files: await Promise.all(
                  files.map(async ({ file }) => ({
                    filename: file.name.slice(-200),
                    contentType: file.type || "application/octet-stream",
                    bytes: new Uint8Array(await file.arrayBuffer()),
                  })),
                ),
              }
            : {}),
          ...(passcode ? { passcode } : {}),
          e2ee: view.e2ee,
        },
      );
      setText("");
      setFiles([]);
      setArmed(null);
      await onSent(true);
    } catch (error) {
      const refusal = error instanceof ExternalRequestClientError;
      if (refusal && error.status === 409) setBeaten(true);
      setSaid({
        text:
          refusal && error.status === 409
            ? "Something changed while you were writing. Look over the thread and try again."
            : failure(error),
        bad: true,
      });
      if (refusal && [403, 404, 409, 410].includes(error.status))
        await onSent(false);
    } finally {
      setSending(null);
    }
  }

  const replyWith: "reply" | "upload" = may.reply ? "reply" : "upload";
  const canReply =
    may.reply ||
    (may.upload && (may.decisions.length === 0 || files.length > 0));
  const solidDecision = (each: Decision) =>
    each === "approve" || (may.decisions.length === 1 && !canReply);

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (armed) void send(armed);
      else if (canReply) void send(replyWith);
      else if (may.decisions.length === 1) void send(may.decisions[0]);
    }
    if (event.key === "Escape" && armed) {
      event.stopPropagation();
      setArmed(null);
      setSaid(null);
    }
  }

  function onPaste(event: ClipboardEvent) {
    if (event.clipboardData.files.length === 0 || !attach) return;
    event.preventDefault();
    add(event.clipboardData.files);
  }

  const placeholder =
    armed === "request_changes"
      ? "Say what should change"
      : armed === "approve" || !canReply
        ? "Add a note to your answer"
        : may.reply
          ? "Write a reply"
          : "Add a note to your file";
  const sendLabel = may.reply
    ? "Reply"
    : files.length > 1
      ? "Send files"
      : "Send file";
  return (
    <div
      className="rq-composer"
      onKeyDown={onKeyDown}
      onPaste={onPaste}
      onDragOver={(event) => {
        if (!carriesFiles(event)) return;
        event.preventDefault();
        setOver(attach && !busy);
      }}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null))
          setOver(false);
      }}
      onDrop={(event) => {
        if (!carriesFiles(event)) return;
        event.preventDefault();
        setOver(false);
        add(event.dataTransfer.files);
      }}
    >
      {said ? (
        <p className={said.bad ? "rq-alert" : "rq-say"} role="alert">
          {said.text}
        </p>
      ) : null}
      <div className="rq-box">
        {refused.map((each) => (
          <p className="rq-refused" role="alert" key={each.id}>
            <span>
              <b>{each.name}</b> {each.why}
            </span>
            <button
              type="button"
              className="rq-icon sm"
              aria-label="Dismiss"
              onClick={() =>
                setRefused((now) => now.filter(({ id }) => id !== each.id))
              }
            >
              <IconClose size={14} />
            </button>
          </p>
        ))}
        {files.length > 0 ? (
          <div className="rq-draft-files">
            {files.map(({ id, file }) => (
              <FileChip
                key={id}
                icon={iconForName(file.name)}
                name={file.name}
                note={fileSize(file.size)}
                end={
                  <button
                    type="button"
                    className="rq-icon sm"
                    aria-label={`Remove ${file.name}`}
                    disabled={busy}
                    onClick={() => {
                      setFiles((now) => now.filter((each) => each.id !== id));
                      field.current?.focus();
                    }}
                  >
                    <IconClose size={14} />
                  </button>
                }
              />
            ))}
          </div>
        ) : null}
        <div className="rq-grow" data-value={text}>
          <textarea
            ref={field}
            rows={1}
            maxLength={TEXT_CAP}
            aria-label={placeholder}
            placeholder={placeholder}
            value={text}
            readOnly={busy}
            onChange={(event) => {
              setText(event.target.value);
              if (said) setSaid(null);
            }}
          />
        </div>
        {armed && may.once ? (
          <p className="rq-say">You can only answer once.</p>
        ) : null}
        <div className="rq-bar">
          {attach ? (
            <>
              <button
                type="button"
                className="rq-icon"
                aria-label={`Attach files, up to ${fileSize(perFile)} each`}
                title={`Attach files, up to ${fileSize(perFile)} each`}
                disabled={busy}
                onClick={() => picker.current?.click()}
              >
                <IconPaperclip size={17} />
              </button>
              <input
                ref={picker}
                type="file"
                multiple
                hidden
                onChange={(event) => {
                  add([...(event.target.files ?? [])]);
                  event.target.value = "";
                }}
              />
            </>
          ) : null}
          <span className="rq-gap" />
          {armed ? (
            <>
              <button
                type="button"
                className="rq-btn text"
                disabled={busy}
                onClick={() => {
                  setArmed(null);
                  setSaid(null);
                  field.current?.focus();
                }}
              >
                Cancel
              </button>
              <button
                type="button"
                className="rq-btn solid"
                disabled={busy}
                onClick={() => void send(armed)}
              >
                {busy ? "Sending…" : DECISIONS[armed].label}
              </button>
            </>
          ) : (
            <>
              {canReply ? (
                <button
                  type="button"
                  className={
                    may.decisions.length > 0 ? "rq-btn text" : "rq-btn solid"
                  }
                  title={`${sendLabel} (${mac ? "⌘↵" : "Ctrl+Enter"})`}
                  disabled={busy}
                  onClick={() => void send(replyWith)}
                >
                  {sending === replyWith ? "Sending…" : sendLabel}
                </button>
              ) : null}
              {may.decisions.map((each) => (
                <button
                  type="button"
                  key={each}
                  className={
                    solidDecision(each) ? "rq-btn solid" : "rq-btn quiet"
                  }
                  disabled={busy}
                  onClick={() => void send(each)}
                >
                  {sending === each ? "Sending…" : DECISIONS[each].label}
                </button>
              ))}
            </>
          )}
        </div>
        {over ? <div className="rq-over">Drop files to attach</div> : null}
      </div>
      <div className="rq-strip">
        <label className="rq-as">
          <span>{name ? "As" : <span className="rq-sr">Your name</span>}</span>
          <span className="rq-as-field" data-value={name || "Add your name"}>
            <input
              value={name}
              placeholder="Add your name"
              maxLength={120}
              autoComplete="name"
              size={1}
              onChange={(event) => onName(event.target.value)}
            />
          </span>
          <IconPencil size={12} />
        </label>
        <span className="rq-gap" />
        {may.forward ? (
          <button
            ref={forwardButton}
            type="button"
            className="rq-forward"
            disabled={busy}
            onClick={() => setForwarding(true)}
          >
            <IconForward size={14} />
            Forward
          </button>
        ) : may.passesOn ? (
          <span>Can’t be forwarded again</span>
        ) : null}
      </div>
    </div>
  );
}
