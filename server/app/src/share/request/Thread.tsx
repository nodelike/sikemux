import {
  IconArrowDown,
  IconCheck,
  IconClock,
  IconDownload,
  IconPencil,
} from "@shared/ui/Icons";
import {
  Fragment,
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

import sikemuxMarkBlack from "../../../../../brand/mark/mark-black.svg";
import sikemuxMark from "../../../../../brand/mark/mark-purple.svg";
import { useLight } from "../look.ts";
import { iconForName } from "../reader/fileKinds.ts";
import type {
  DecryptedExternalRequestEntry,
  DecryptedExternalRequestUpload,
  DecryptedExternalRequestView,
} from "../requestClient.ts";
import { FileChip } from "./FileChip.tsx";
import {
  afterDecision,
  dueLine,
  fileSize,
  initials,
  lastDecision,
  permissions,
  questionOf,
  splitName,
  when,
} from "./words.ts";

/** A file the request came with, as the artifact beside the thread holds it. */
export type RequestFile = { name: string; icon: string; note?: string };

const BULLET = /^\s*[-*•]\s+/;

/** What someone typed: paragraphs and dashed lists, and nothing that can act as a page. */
function PlainText({ text }: { text: string }) {
  const blocks = text
    .trim()
    .split(/\n\s*\n/)
    .flatMap((block) => {
      const runs: { list: boolean; lines: string[] }[] = [];
      for (const line of block.split("\n")) {
        const list = BULLET.test(line);
        const run = runs.at(-1);
        if (run?.list === list) run.lines.push(line);
        else runs.push({ list, lines: [line] });
      }
      return runs;
    });
  return blocks.map(({ list, lines }, at) =>
    list ? (
      <ul key={at}>
        {lines.map((line, each) => (
          <li key={each}>{line.replace(BULLET, "")}</li>
        ))}
      </ul>
    ) : (
      <p key={at}>{lines.join("\n")}</p>
    ),
  );
}

function Name({ label }: { label: string }) {
  const [name, from] = splitName(label);
  return (
    <>
      <b>{name}</b>
      {from ? <span className="rq-org">{from}</span> : null}
    </>
  );
}

function Face({ agent, label }: { agent?: boolean; label: string }) {
  const light = useLight();
  return (
    <span className="rq-face" aria-hidden="true">
      {agent ? (
        <img src={light ? sikemuxMarkBlack : sikemuxMark} alt="" />
      ) : (
        initials(label)
      )}
    </span>
  );
}

function verbOf(entry: DecryptedExternalRequestEntry): ReactNode {
  switch (entry.action) {
    case "approve":
      return (
        <>
          <IconCheck size={14} className="ok" />
          approved this
        </>
      );
    case "request_changes":
      return (
        <>
          <IconPencil size={14} className="chg" />
          requested changes
        </>
      );
    case "upload":
      return entry.uploads.length > 1
        ? `added ${entry.uploads.length} files`
        : "added a file";
    case "revise":
      return "updated the file";
    case "forward":
      return (
        <>
          forwarded this to <b>{entry.forwardedToLabel ?? "someone else"}</b>
        </>
      );
    case "reply":
      return null;
  }
}

function Row({
  face,
  head,
  at,
  fresh,
  children,
}: {
  face: ReactNode;
  head: ReactNode;
  at?: string;
  fresh?: boolean;
  children?: ReactNode;
}) {
  return (
    <li className={fresh ? "rq-entry new" : "rq-entry"}>
      {face}
      <div className="rq-entry-body">
        <p className="rq-entry-head">{head}</p>
        {at ? <time dateTime={at}>{when(at)}</time> : null}
        {children}
      </div>
    </li>
  );
}

function AgentTag() {
  return <span className="rq-ai">AI agent</span>;
}

/** Files sent through the thread, each one a click from being downloaded. */
function Uploads({
  uploads,
  downloading,
  onDownload,
}: {
  uploads: DecryptedExternalRequestUpload[];
  downloading: ReadonlySet<string>;
  onDownload: (upload: DecryptedExternalRequestUpload) => void;
}) {
  const byName = uploads.toSorted((a, b) =>
    a.filename.localeCompare(b.filename, undefined, { numeric: true }),
  );
  return byName.map((upload) =>
    upload.decryptionError ? (
      <p key={upload.id} className="rq-due rq-unopened">
        This file couldn’t be opened.
      </p>
    ) : (
      <FileChip
        key={upload.id}
        icon={iconForName(upload.filename)}
        name={upload.filename}
        note={fileSize(upload.size)}
        label={`Download ${upload.filename}, ${fileSize(upload.size)}`}
        busy={downloading.has(upload.id)}
        end={
          downloading.has(upload.id) ? (
            <span className="rq-spin" />
          ) : (
            <IconDownload size={14} />
          )
        }
        onClick={() => onDownload(upload)}
      />
    ),
  );
}

function Entry({
  entry,
  fresh,
  foot,
  latestFile,
  downloading,
  onDownload,
  onOpenFile,
}: {
  entry: DecryptedExternalRequestEntry;
  fresh: boolean;
  foot: string;
  /** The file this entry left as it is now. */
  latestFile: RequestFile | null;
  downloading: ReadonlySet<string>;
  onDownload: (upload: DecryptedExternalRequestUpload) => void;
  onOpenFile: (file: RequestFile) => void;
}) {
  const label =
    entry.actorName ??
    (entry.isAgent
      ? "Agent"
      : entry.authorRole === "sender"
        ? "The sender"
        : "Guest");
  const verb = verbOf(entry);
  const text = entry.text ?? entry.note;
  return (
    <Row
      face={<Face agent={entry.isAgent} label={label} />}
      at={entry.respondedAt}
      fresh={fresh}
      head={
        <>
          <Name label={label} />
          {entry.isAgent ? <AgentTag /> : null}
          {verb ? <span className="rq-verb"> {verb}</span> : null}
        </>
      }
    >
      {entry.decryptionError ? (
        <p className="rq-due">This message can’t be read with this link.</p>
      ) : null}
      {text ? (
        <div className="rq-text">
          <PlainText text={text} />
        </div>
      ) : null}
      {latestFile || entry.uploads.length > 0 ? (
        <div className="rq-files">
          {latestFile ? (
            <FileChip
              icon={latestFile.icon}
              name={latestFile.name}
              note="Latest version"
              onClick={() => onOpenFile(latestFile)}
            />
          ) : null}
          <Uploads
            uploads={entry.uploads}
            downloading={downloading}
            onDownload={onDownload}
          />
        </div>
      ) : null}
      {entry.fileUpdateLabel && !latestFile ? (
        <p className="rq-due">{entry.fileUpdateLabel}</p>
      ) : null}
      {foot ? <p className="rq-due">{foot}</p> : null}
    </Row>
  );
}

export function Thread({
  view,
  files,
  passedOn,
  downloading,
  sent,
  onDownload,
  onOpenFile,
}: {
  view: DecryptedExternalRequestView;
  files: RequestFile[];
  /** This link was just forwarded, so nothing on it is still to answer. */
  passedOn: boolean;
  downloading: ReadonlySet<string>;
  /** How many messages this tab has sent. Each one brings the thread to its end. */
  sent: number;
  onDownload: (upload: DecryptedExternalRequestUpload) => void;
  onOpenFile: (file: RequestFile) => void;
}) {
  const entries = view.responses ?? [];
  const [known] = useState(() => new Set(entries.map(({ id }) => id)));
  const list = useRef<HTMLDivElement>(null);
  const [below, setBelow] = useState(false);
  const atEnd = useRef(false);

  function measure() {
    const el = list.current;
    if (!el) return;
    const left = el.scrollHeight - el.scrollTop - el.clientHeight;
    atEnd.current = left <= 60 && el.scrollTop > 0;
    setBelow(left > 60);
  }

  function toEnd(smooth: boolean) {
    list.current?.scrollTo({
      top: list.current.scrollHeight,
      behavior:
        smooth && !matchMedia("(prefers-reduced-motion: reduce)").matches
          ? "smooth"
          : "auto",
    });
  }

  useEffect(() => {
    const el = list.current;
    if (!el) return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    if (el.firstElementChild) observer.observe(el.firstElementChild);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (sent > 0) toEnd(true);
  }, [sent]);

  const count = entries.length;
  useLayoutEffect(() => {
    if (atEnd.current) toEnd(false);
  }, [count]);

  const updates = entries.filter(
    (entry) => entry.action === "revise" && entry.pageRevision,
  );
  const newest = updates.at(-1);
  const replaced = (file: RequestFile) =>
    files.length === 1
      ? updates.length > 0
      : updates.some(({ fileUpdateLabel }) => fileUpdateLabel === file.name);
  const newestFile = newest
    ? (files.find(({ name }) => name === newest.fileUpdateLabel) ??
      (files.length === 1 ? files[0] : null))
    : null;

  const answered = new Set(
    entries.flatMap(({ uploads }) => uploads.map(({ id }) => id)),
  );
  const opening = (view.uploads ?? []).filter(({ id }) => !answered.has(id));
  const decision = lastDecision(view);
  const sender = view.senderLabel ?? "The sender";
  const agent = view.agentStatus;
  return (
    <div className="rq-list-box">
      <div
        ref={list}
        className="rq-list"
        tabIndex={0}
        role="region"
        aria-label="Messages"
        onScroll={measure}
      >
        <ol>
          <Row
            face={<Face label={sender} />}
            at={view.createdAt}
            head={
              <>
                <Name label={sender} />{" "}
                <span className="rq-verb">
                  {view.recipientLabel && count === 0 ? (
                    <>
                      sent this to <b>{splitName(view.recipientLabel)[0]}</b>
                    </>
                  ) : (
                    "started this"
                  )}
                </span>
              </>
            }
          >
            {view.status === "pending" && !passedOn ? (
              <p className="rq-due">
                <IconClock size={13} />
                {dueLine(view)}
              </p>
            ) : null}
            <div className="rq-text">
              <p className="rq-question">{questionOf(view)}</p>
              {view.summary ? <PlainText text={view.summary} /> : null}
            </div>
            {files.length + opening.length > 0 ? (
              <div className="rq-files">
                {files.map((file, at) => {
                  const old = replaced(file);
                  return (
                    <FileChip
                      key={at}
                      icon={file.icon}
                      name={file.name}
                      note={old ? "Earlier version" : file.note}
                      faded={old}
                      onClick={old ? undefined : () => onOpenFile(file)}
                    />
                  );
                })}
                <Uploads
                  uploads={opening}
                  downloading={downloading}
                  onDownload={onDownload}
                />
              </div>
            ) : null}
          </Row>
          {entries.map((entry) => (
            <Fragment key={entry.id}>
              <Entry
                entry={entry}
                fresh={!known.has(entry.id)}
                foot={
                  entry === decision &&
                  view.status !== "pending" &&
                  permissions(view).decisions.length > 0 &&
                  !passedOn
                    ? afterDecision(view)
                    : ""
                }
                latestFile={entry === newest ? newestFile : null}
                downloading={downloading}
                onDownload={onDownload}
                onOpenFile={onOpenFile}
              />
            </Fragment>
          ))}
          {agent?.state === "working" ? (
            <Row
              face={<Face agent label="" />}
              head={
                <>
                  <Name label={agent.actorName ?? "Agent"} />
                  <AgentTag />
                </>
              }
            >
              <p className="rq-working" role="status">
                <i />
                {agent.label ??
                  (view.status === "changes_requested"
                    ? "Working on your changes"
                    : "Working on it")}
              </p>
            </Row>
          ) : null}
        </ol>
      </div>
      {below ? (
        <button type="button" className="rq-latest" onClick={() => toEnd(true)}>
          <IconArrowDown size={14} />
          Latest
        </button>
      ) : null}
    </div>
  );
}
