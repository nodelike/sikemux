import type { ShareLink } from "@shared/share/link";
import {
  IconCheck,
  IconClock,
  IconClose,
  IconForward,
  IconMessage,
  IconPanelRight,
  IconPencil,
} from "@shared/ui/Icons";
import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

import { useAppAuth, useAppUser } from "../auth/context.tsx";
import { restoreStashedPageKeyHref } from "../auth/oidcPayload.ts";
import { config } from "../config.ts";
import { useShareLook } from "./look.ts";
import { ReaderBar } from "./ReaderBar.tsx";
import { iconForName, iconOf } from "./reader/fileKinds.ts";
import { Composer, type Forwarded } from "./request/Composer.tsx";
import {
  type Lock,
  PasscodeGate,
  useCountdown,
} from "./request/PasscodeGate.tsx";
import { type RequestFile, Thread } from "./request/Thread.tsx";
import {
  afterDecision,
  countdown,
  dueLine,
  invited,
  outcomeOf,
  questionOf,
} from "./request/words.ts";
import {
  type DecryptedExternalRequestUpload,
  type DecryptedExternalRequestView,
  downloadExternalRequestFile,
  ExternalRequestClientError,
  fetchExternalRequest,
  parseRequestLink,
  parseRequestToken,
} from "./requestClient.ts";
import { SandboxFrame } from "./SandboxFrame.tsx";
import { saveFile } from "./saveFile.ts";
import { homeAction, ShareGate } from "./ShareGate.tsx";
import { useMedia } from "./useMedia.ts";
import { type LoadedArtifact, useSharedArtifact } from "./useSharedArtifact.ts";
import "../chat/styles.css";
import "../chat/styles/share.css";
import "./request/request.css";

const UniversalReader = lazy(() => import("./reader/UniversalReader.tsx"));
const ShareSignIn = lazy(() => import("./ShareSignIn.tsx"));

const POLL = 10_000;
const POLL_WORKING = 5_000;
const POLL_FAILED = 30_000;

type Ending = "expired" | "withdrawn" | "forwarded" | "missing";
type Link = { token: string; key: string };

type State =
  | { kind: "loading" }
  | { kind: "failed" }
  | { kind: "busy"; until: number }
  | { kind: "ended"; ending: Ending }
  | { kind: "locked"; view: DecryptedExternalRequestView }
  | { kind: "open"; view: DecryptedExternalRequestView };

const ENDINGS = {
  expired: {
    icon: "clock",
    title: "This link has expired",
    lede: "Its deadline has passed. If this is still needed, ask the sender for a new link.",
  },
  withdrawn: {
    icon: "link",
    title: "This link was withdrawn",
    lede: "The sender turned it off. If you still need it, contact the sender.",
  },
  forwarded: {
    icon: "message",
    title: "This was forwarded to someone else",
    lede: "They have their own link now, and only that one works.",
  },
  missing: {
    icon: "link",
    title: "This link doesn’t work",
    lede: "Part of the address may be missing. Open it again from the original message, or ask the sender for a new link.",
  },
  incomplete: {
    icon: "link",
    title: "This link is incomplete",
    lede: "Ask the sender to copy and resend the full link.",
  },
} as const;

function endingOf(error: ExternalRequestClientError): Ending | null {
  switch (error.code) {
    case "request_expired":
      return "expired";
    case "request_withdrawn":
      return "withdrawn";
    case "request_forwarded":
      return "forwarded";
    default:
      return error.status === 404 ||
        error.status === 410 ||
        error.status === 400
        ? "missing"
        : null;
  }
}

function waitUntil(error: ExternalRequestClientError): number {
  return error.lockedUntil
    ? Date.parse(error.lockedUntil)
    : Date.now() + (error.retryAfterSeconds ?? 60) * 1000;
}

/** Loads the request, unlocks it, and keeps it current while someone is looking. */
function useRequest(link: Link | null) {
  const [state, setState] = useState<State>({ kind: "loading" });
  const [lock, setLock] = useState<Lock | null>(null);
  const [said, setSaid] = useState<"wrong" | "failed" | null>(null);
  const [opening, setOpening] = useState(false);
  const [passcode, setPasscode] = useState<string>();
  const current = useRef<string>(undefined);

  /** Says whether the server answered, so a failing connection is asked less often. */
  const load = useCallback(
    async (code = current.current): Promise<boolean> => {
      if (!link) return false;
      try {
        const view = await fetchExternalRequest(
          config.apiUrl,
          link,
          code ? { passcode: code } : {},
        );
        if (view.decryptionError) {
          setState({ kind: "ended", ending: "missing" });
          return true;
        }
        current.current = view.locked ? undefined : code;
        setPasscode(current.current);
        if (view.lockedUntil && Date.parse(view.lockedUntil) > Date.now())
          setLock({ until: Date.parse(view.lockedUntil), reason: "passcode" });
        setSaid(null);
        setState((now) => {
          const next: State = { kind: view.locked ? "locked" : "open", view };
          return JSON.stringify(now) === JSON.stringify(next) ? now : next;
        });
        return true;
      } catch (error) {
        const refusal =
          error instanceof ExternalRequestClientError ? error : null;
        const ending = refusal ? endingOf(refusal) : null;
        if (ending) {
          setState({ kind: "ended", ending });
          return true;
        }
        if (refusal?.status === 403 && code) {
          current.current = undefined;
          setSaid("wrong");
          setState((now) =>
            now.kind === "open" ? { kind: "locked", view: now.view } : now,
          );
          return true;
        }
        if (refusal?.status === 429)
          setLock({
            until: waitUntil(refusal),
            reason:
              refusal.lockoutReason === "passcode_attempts"
                ? "passcode"
                : "rate",
          });
        else setSaid("failed");
        setState((now) => {
          if (now.kind !== "loading" && now.kind !== "busy") return now;
          return refusal?.status === 429
            ? { kind: "busy", until: waitUntil(refusal) }
            : { kind: "failed" };
        });
        return false;
      }
    },
    [link],
  );

  const unlock = useCallback(
    async (code: string) => {
      setOpening(true);
      setSaid(null);
      await load(code);
      setOpening(false);
    },
    [load],
  );

  const clearLock = useCallback(() => setLock(null), []);

  return { state, lock, said, opening, passcode, load, unlock, clearLock };
}

function usePolling(load: () => Promise<boolean>, every: number | null) {
  useEffect(() => {
    if (every === null) return;
    const wait = every;
    let timer: ReturnType<typeof setTimeout>;
    let stopped = false;
    let running = false;
    async function look() {
      clearTimeout(timer);
      if (running || document.visibilityState !== "visible") return;
      running = true;
      const answered = await load();
      running = false;
      if (!stopped) timer = setTimeout(look, answered ? wait : POLL_FAILED);
    }
    const now = () => void look();
    timer = setTimeout(look, wait);
    window.addEventListener("focus", now);
    document.addEventListener("visibilitychange", now);
    return () => {
      stopped = true;
      clearTimeout(timer);
      window.removeEventListener("focus", now);
      document.removeEventListener("visibilitychange", now);
    };
  }, [load, every]);
}

function TooManyTries({ until, onEnd }: { until: number; onEnd: () => void }) {
  const left = useCountdown(until, onEnd);
  return (
    <ShareGate
      title="Too many tries"
      lede="This link was opened too often in a short time."
      icon="clock"
      tone="amber"
    >
      <p className="sh-gate-lede">
        It opens again in <span role="timer">{countdown(left)}</span>.
      </p>
    </ShareGate>
  );
}

/**
 * A request someone sent out, at `/r/<token>#<key>`: what they want looked at, with the thread
 * and the answer beside it. Nobody needs an account. The key after `#` never leaves the browser.
 */
export default function RequestPage() {
  const { isSignedIn } = useAppAuth();
  const { link, incomplete } = useMemo(() => {
    const href = restoreStashedPageKeyHref();
    const link = parseRequestLink(href);
    return { link, incomplete: !link && parseRequestToken(href) !== null };
  }, []);
  const request = useRequest(link);
  const { state, load, clearLock } = request;
  const [forwarded, setForwarded] = useState<Forwarded | null>(null);
  const view = state.kind === "open" ? state.view : null;
  useShareLook();

  useEffect(() => {
    // The first read of the link starts here, and every later one goes through the same door.
    void load();
  }, [load]);
  usePolling(
    load,
    !view || forwarded
      ? null
      : view.agentStatus?.state === "working"
        ? POLL_WORKING
        : POLL,
  );

  const title =
    state.kind === "open" || state.kind === "locked" ? state.view.title : "";
  useEffect(() => {
    document.title = title ? `${title} · Sikemux` : "Shared request · Sikemux";
  }, [title]);

  const home = homeAction(Boolean(isSignedIn));
  if (!link)
    return (
      <ShareGate
        {...ENDINGS[incomplete ? "incomplete" : "missing"]}
        tone="failed"
        action={home}
      />
    );
  if (state.kind === "ended")
    return (
      <ShareGate
        {...ENDINGS[state.ending]}
        tone={state.ending === "missing" ? "failed" : "waiting"}
        action={home}
      />
    );
  if (state.kind === "loading")
    return (
      <ShareGate
        title="Opening this link…"
        icon="message"
        tone="waiting"
        foot={false}
      />
    );
  if (state.kind === "failed")
    return (
      <ShareGate
        title="This link didn’t load"
        lede="Check your connection and reload the page. If this keeps happening, ask the sender."
        icon="link"
        tone="failed"
        action={{ label: "Reload", onClick: () => location.reload() }}
      />
    );
  if (state.kind === "busy")
    return <TooManyTries until={state.until} onEnd={() => void load()} />;
  if (state.kind === "locked")
    return (
      <PasscodeGate
        title={state.view.title}
        sender={state.view.senderLabel}
        expiresAt={state.view.expiresAt}
        lock={request.lock}
        wrong={request.said === "wrong"}
        failed={request.said === "failed"}
        busy={request.opening}
        onUnlock={clearLock}
        onSubmit={(code) => void request.unlock(code)}
      />
    );
  return (
    <OpenRequest
      view={state.view}
      link={link}
      passcode={request.passcode}
      forwarded={forwarded}
      onForwarded={setForwarded}
      load={load}
    />
  );
}

/** What the artifact beside the thread is, for the encryption tag and the files in the thread. */
function describe(loaded: LoadedArtifact): {
  files: RequestFile[];
  is: string;
} {
  if (loaded.kind !== "page") return { files: [], is: "artifact" };
  const { page } = loaded;
  if (page.version === 3 && page.items?.length)
    return {
      files: page.items.map((item) => ({
        name: item.name,
        icon: iconOf(item),
      })),
      is: page.items.length > 1 ? "set of files" : "file",
    };
  return {
    files: page.title
      ? [{ name: page.title, icon: iconForName("artifact.html") }]
      : [],
    is: "artifact",
  };
}

function ArtifactNotice({
  loaded,
  open,
}: {
  loaded: LoadedArtifact;
  open: boolean;
}) {
  if (loaded.kind === "loading")
    return (
      <div className="rq-notice" role="status">
        <p>Opening the artifact…</p>
      </div>
    );
  const gone = loaded.kind === "gone";
  const rest = open ? " You can still use the thread." : "";
  return (
    <div className="rq-notice" role="status">
      <h2>
        {gone
          ? "This artifact isn’t shared any more"
          : "The artifact didn’t load"}
      </h2>
      <p>
        {gone
          ? `The sender stopped sharing this. Ask them for a new link.${rest}`
          : `Something went wrong fetching it. Reload the page, or ask the sender if this keeps happening.${rest}`}
      </p>
      {gone ? null : (
        <button
          type="button"
          className="rq-btn quiet"
          onClick={() => location.reload()}
        >
          Reload
        </button>
      )}
    </div>
  );
}

/** What the phone's bottom bar says: the question, or how it was settled. */
function DockLines({
  view,
  forwardedTo,
}: {
  view: DecryptedExternalRequestView;
  forwardedTo?: string;
}) {
  if (forwardedTo)
    return (
      <p className="rq-dock-question">
        <IconForward size={16} />
        Forwarded to {forwardedTo}
      </p>
    );
  const outcome = outcomeOf(view);
  if (outcome) {
    const after = afterDecision(view);
    return (
      <>
        <p className="rq-dock-question">
          {view.status === "approved" ? (
            <IconCheck size={16} className="ok" />
          ) : (
            <IconPencil size={16} className="chg" />
          )}
          {outcome}
        </p>
        {after ? <p className="rq-due">{after}</p> : null}
      </>
    );
  }
  return (
    <>
      <p className="rq-dock-question">{questionOf(view)}</p>
      {view.status === "pending" ? (
        <p className="rq-due">
          <IconClock size={13} />
          {dueLine(view)}
        </p>
      ) : null}
    </>
  );
}

function OpenRequest({
  view,
  link,
  passcode,
  forwarded,
  onForwarded,
  load,
}: {
  view: DecryptedExternalRequestView;
  link: Link;
  passcode?: string;
  forwarded: Forwarded | null;
  onForwarded: (forwarded: Forwarded) => void;
  load: () => Promise<boolean>;
}) {
  const { user } = useAppUser();
  const [typedName, setTypedName] = useState<string | null>(null);
  const name =
    typedName ?? invited(view) ?? view.viewer?.name ?? user?.fullName ?? "";
  const [signingIn, setSigningIn] = useState(false);
  const [sent, setSent] = useState(0);
  const [downloading, setDownloading] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const [toast, setToast] = useState<string | null>(null);

  const phone = useMedia("(max-width: 859px)");
  const tight = useMedia("(max-width: 1199px)");
  const small = useMedia("(max-width: 700px)");
  const [open, setOpen] = useState(true);
  const [raised, setRaised] = useState(false);
  const [nameSlot, setNameSlot] = useState<HTMLElement | null>(null);
  const [actionsSlot, setActionsSlot] = useState<HTMLElement | null>(null);
  const [pick, setPick] = useState<{ name: string } | null>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const rail = useRef<HTMLElement>(null);
  const closer = useRef<HTMLButtonElement>(null);

  const { pageId, pageRevision, pageUpdatedAt } = view;
  const pageLink = useMemo<ShareLink | null>(
    () => (pageId && link.key ? { id: pageId, key: link.key } : null),
    [pageId, link.key],
  );
  const { loaded, loader, scrollRef, refresh } = useSharedArtifact(pageLink);
  const version = `${pageRevision} ${pageUpdatedAt}`;
  const seen = useRef(version);
  useEffect(() => {
    if (seen.current === version) return;
    seen.current = version;
    void refresh();
  }, [version, refresh]);

  const lone = !pageId;
  const shown = lone || (phone ? raised : open);
  const { files, is } = useMemo(() => describe(loaded), [loaded]);

  const wasShown = useRef(shown);
  useEffect(() => {
    if (wasShown.current === shown) return;
    wasShown.current = shown;
    if (shown) (phone ? closer.current : rail.current)?.focus();
    else opener.current?.focus();
  }, [shown, phone]);

  useEffect(() => {
    if (toast === null) return;
    const timer = setTimeout(() => setToast(null), 5000);
    return () => clearTimeout(timer);
  }, [toast]);

  function show(now: boolean) {
    if (phone) setRaised(now);
    else setOpen(now);
  }

  async function download(upload: DecryptedExternalRequestUpload) {
    if (downloading.has(upload.id)) return;
    setDownloading((now) => new Set(now).add(upload.id));
    try {
      const file = await downloadExternalRequestFile(
        config.apiUrl,
        link,
        view.rootRequestId,
        upload,
        passcode ? { passcode } : {},
      );
      saveFile(
        new Blob([file.bytes as Uint8Array<ArrayBuffer>], {
          type: file.contentType,
        }),
        file.filename,
      );
    } catch {
      setToast(`${upload.filename} didn’t download. Try again.`);
    } finally {
      setDownloading((now) => {
        const next = new Set(now);
        next.delete(upload.id);
        return next;
      });
    }
  }

  if (signingIn)
    return (
      <Suspense fallback={null}>
        <ShareSignIn lede="Sign in to answer with your own name." />
      </Suspense>
    );

  const sheetUp = phone && raised && !lone;
  const reader = loaded.kind === "page" && loaded.page.version === 3;
  const count = 1 + (view.responses?.length ?? 0);
  const about = lone
    ? "Only people with the full link can read or answer this."
    : `Only people with the full link can open this ${is}. The same goes for messages and files in the thread.`;
  const bodyClass = [
    "rq-body",
    lone ? "lone" : "",
    !lone && !phone && !open ? "closed" : "",
    sheetUp ? "up" : "",
  ]
    .filter(Boolean)
    .join(" ");
  return (
    <div className="rq">
      <div className="rq-top" inert={sheetUp}>
        <ReaderBar
          center={
            reader ? (
              <span className="rq-slot" ref={setNameSlot} />
            ) : (
              <span className="sh-bar-title" title={view.title}>
                {view.title}
              </span>
            )
          }
          sealed={view.e2ee ? about : undefined}
          onSignIn={() => setSigningIn(true)}
          actions={
            <>
              <span className="rq-slot" ref={setActionsSlot} />
              {lone || phone ? null : (
                <button
                  ref={opener}
                  type="button"
                  className="sh-btn q rq-toggle"
                  aria-expanded={open}
                  onClick={() => show(!open)}
                >
                  {open ? (
                    <>
                      <IconPanelRight size={15} />
                      <span>Hide thread</span>
                    </>
                  ) : (
                    <>
                      <IconMessage size={15} />
                      <span>Open thread</span>
                      <i>{count}</i>
                    </>
                  )}
                </button>
              )}
            </>
          }
        />
      </div>
      <div className={bodyClass}>
        {lone ? null : (
          <section className="rq-view" aria-label="Artifact" inert={sheetUp}>
            {loaded.kind !== "page" || !pageLink ? (
              <ArtifactNotice
                loaded={pageLink ? loaded : { kind: "gone" }}
                open={view.canRespond === true && !forwarded}
              />
            ) : reader ? (
              <Suspense fallback={<div className="rq-doc" />}>
                <UniversalReader
                  key={loaded.generation}
                  link={pageLink}
                  proof={loaded.proof}
                  page={loaded.page}
                  scrollRef={scrollRef}
                  scroll={loaded.scroll}
                  within={{
                    name: nameSlot,
                    actions: actionsSlot,
                    stacked: small || (tight && !phone && open),
                    pick,
                  }}
                />
              </Suspense>
            ) : (
              <SandboxFrame
                srcDoc={loaded.srcDoc}
                title={loaded.page.title || "Shared artifact"}
                loader={loader}
                scrollRef={scrollRef}
              />
            )}
          </section>
        )}
        {phone && !lone ? (
          <div className="rq-dock" inert={sheetUp}>
            <DockLines view={view} forwardedTo={forwarded?.to} />
            <button
              ref={opener}
              type="button"
              className="rq-btn solid"
              aria-expanded={raised}
              onClick={() => show(true)}
            >
              Open thread
              <i>{count}</i>
            </button>
          </div>
        ) : null}
        {phone && !lone ? (
          <div className="rq-veil" onClick={() => show(false)} />
        ) : null}
        <aside
          ref={rail}
          className="rq-rail"
          tabIndex={-1}
          inert={!shown}
          aria-label="Thread"
          {...(sheetUp ? { role: "dialog", "aria-modal": true } : {})}
          onKeyDown={(event) => {
            if (event.key === "Escape" && sheetUp) show(false);
          }}
        >
          {phone && !lone ? (
            <button
              ref={closer}
              type="button"
              className="rq-icon rq-close"
              aria-label="Close thread"
              onClick={() => show(false)}
            >
              <IconClose size={18} />
            </button>
          ) : null}
          <Thread
            view={view}
            files={files}
            passedOn={forwarded !== null}
            downloading={downloading}
            sent={sent}
            onDownload={(upload) => void download(upload)}
            onOpenFile={(file) => {
              setPick({ name: file.name });
              if (phone) show(false);
            }}
          />
          <Composer
            view={view}
            link={link}
            passcode={passcode}
            name={name}
            forwarded={forwarded}
            onName={setTypedName}
            onSent={async (accepted) => {
              await load();
              if (accepted) setSent((now) => now + 1);
            }}
            onForwarded={onForwarded}
          />
        </aside>
      </div>
      {toast ? (
        <p className="rq-toast" role="alert">
          {toast}
        </p>
      ) : null}
    </div>
  );
}
