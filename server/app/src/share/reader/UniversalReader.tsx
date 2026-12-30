import type { ShareLink } from "@shared/share/link";
import { IconCheck, IconDownload } from "@shared/ui/Icons";
import {
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";

import {
  ChunkedAssetLoader,
  type SealedPage,
  type ShareAssetEntry,
  type SharedDeliverableItem,
} from "../chunkedAssets.ts";
import { useAuthConfig } from "../../auth/context.tsx";
import { ReaderBar } from "../ReaderBar.tsx";
import { framedHtml, SandboxFrame, type ScrollPos } from "../SandboxFrame.tsx";
import { saveFile } from "../saveFile.ts";
import { DeckView, SlideView, useNarrow } from "./Deck.tsx";
import { iconOf } from "./fileKinds.ts";
import { SheetCorner, TableView, WorkbookView } from "./Ledger.tsx";
import type { OpenDeck } from "./pptx.ts";
import {
  downloadName,
  ReaderStore,
  settle,
  TILE_CAP,
  viewingOf,
} from "./store.ts";
import type { Sheet, Workbook } from "./table.ts";
import { storedZip } from "./zip.ts";
import "./reader.css";

/** Which file each share had open, so a refreshed share comes back on the same one. */
const remembered = new Map<string, string>();

/** Lets only a couple of rail tiles decrypt at once, so the open file comes first. */
function queue(most: number) {
  let running = 0;
  const waiting: (() => void)[] = [];
  return async function run<T>(work: () => Promise<T>): Promise<T> {
    if (running >= most) await new Promise<void>((go) => waiting.push(go));
    running++;
    try {
      return await work();
    } finally {
      running--;
      waiting.shift()?.();
    }
  };
}

function fallbackItem(page: SealedPage): SharedDeliverableItem {
  return {
    id: "page",
    name: page.title || "Shared artifact",
    title: page.title,
    kind: "artifact",
    mime: "text/html",
    size: page.html.length,
    summary: "",
    shortSummary: "",
    html: page.html,
  };
}

type Thumb =
  | { kind: "picture"; url: string }
  | { kind: "sheet"; sheet: Sheet }
  | { kind: "deck"; deck: OpenDeck };

function Tile({
  item,
  store,
  run,
  narrow,
}: {
  item: SharedDeliverableItem;
  store: ReaderStore;
  run: ReturnType<typeof queue>;
  narrow: boolean;
}) {
  const [thumb, setThumb] = useState<Thumb | Error | undefined>();

  useEffect(() => {
    const viewing = viewingOf(item).kind;
    const small = item.size <= TILE_CAP && Boolean(item.assetRef);
    let making: (() => Promise<Thumb>) | undefined;
    if (item.thumbAssetRef) {
      const ref = item.thumbAssetRef;
      making = async () => ({
        kind: "picture",
        url: await store.url(ref, "image/png"),
      });
    } else if (small && viewing === "image") {
      const ref = item.assetRef ?? "";
      making = async () => ({
        kind: "picture",
        url: await store.url(ref, item.mime),
      });
    } else if (small && viewing === "table") {
      making = async () => ({ kind: "sheet", sheet: await store.table(item) });
    } else if (small && viewing === "workbook") {
      making = async () => ({
        kind: "sheet",
        sheet: await (await store.workbook(item)).load(0),
      });
    } else if (small && viewing === "deck") {
      making = async () => ({ kind: "deck", deck: await store.deck(item) });
    }
    if (!making) return;
    return settle(run(making), setThumb);
  }, [item, store, run]);

  let inside;
  if (thumb && !(thumb instanceof Error)) {
    if (thumb.kind === "picture")
      inside = (
        <img className="tl-picture" src={thumb.url} alt="" draggable={false} />
      );
    else if (thumb.kind === "sheet")
      inside = <SheetCorner sheet={thumb.sheet} />;
    else
      inside = (
        <SlideView
          deck={thumb.deck.deck}
          slide={thumb.deck.deck.slides[0]}
          width={narrow ? 48 : 72}
        />
      );
  } else inside = <img className="tl-icon" src={iconOf(item)} alt="" />;
  return (
    <span
      className={thumb && !(thumb instanceof Error) ? `tl ${thumb.kind}` : "tl"}
      aria-hidden
    >
      {inside}
    </span>
  );
}

function DownloadCard({
  item,
  note,
  busy,
  onDownload,
}: {
  item: SharedDeliverableItem;
  note?: string;
  busy: boolean;
  onDownload: () => void;
}) {
  return (
    <div className="rd-card">
      <img src={iconOf(item)} alt="" />
      <b>{item.name}</b>
      <span>{note ?? (item.summary || item.shortSummary)}</span>
      <button
        type="button"
        className="sh-btn q"
        disabled={busy}
        aria-busy={busy}
        onClick={onDownload}
      >
        <IconDownload size={15} />
        Download
      </button>
    </div>
  );
}

type Model = string | Sheet | Workbook | OpenDeck;

function Viewer({
  item,
  page,
  loader,
  store,
  scrollRef,
  scroll,
  busy,
  corner,
  onDownload,
}: {
  item: SharedDeliverableItem;
  page: SealedPage;
  loader: ChunkedAssetLoader;
  store: ReaderStore;
  scrollRef: RefObject<ScrollPos>;
  /** Where a refreshed share reopens the page. */
  scroll: ScrollPos;
  busy: boolean;
  /** Drawn over a file's view; a web page and a download card go without. */
  corner: ReactNode;
  onDownload: () => void;
}) {
  const viewing = viewingOf(item).kind;
  const [model, setModel] = useState<Model | Error | undefined>();

  useEffect(() => {
    const ref = item.assetRef;
    if (!ref) return;
    if (viewing === "image" || viewing === "pdf")
      return settle(
        store.url(ref, viewing === "pdf" ? "application/pdf" : item.mime),
        setModel,
      );
    if (viewing === "table") return settle(store.table(item), setModel);
    if (viewing === "workbook") return settle(store.workbook(item), setModel);
    if (viewing === "deck") return settle(store.deck(item), setModel);
  }, [item, viewing, store]);

  const srcDoc = useMemo(() => {
    if (viewing !== "frame") return "";
    const prefix = `${item.id}/`;
    const assets: Record<string, ShareAssetEntry> = {};
    for (const ref of [
      ...Object.keys(page.assets),
      ...Object.keys(page.inlineAssets ?? {}),
    ]) {
      const entry = ref.startsWith(prefix) ? loader.getEntry(ref) : null;
      if (entry) assets[ref] = entry;
    }
    return framedHtml(item.html ?? "", assets, scroll);
  }, [item, viewing, page, loader, scroll]);

  if (viewing === "frame")
    return (
      <SandboxFrame
        srcDoc={srcDoc}
        title={item.name}
        loader={loader}
        scrollRef={scrollRef}
      />
    );
  if (viewing === "card" || model instanceof Error)
    return (
      <DownloadCard
        item={item}
        note={
          model instanceof Error
            ? "This file could not be shown here."
            : undefined
        }
        busy={busy}
        onDownload={onDownload}
      />
    );
  if (viewing === "deck" && model)
    return <DeckView deck={(model as OpenDeck).deck} corner={corner} />;
  let view: ReactNode;
  if (model === undefined)
    view = (
      <div className="rd-wait">
        <span />
        Opening {item.name}
      </div>
    );
  else if (viewing === "image")
    view = (
      <div className="rd-image">
        <img src={model as string} alt={item.name} />
      </div>
    );
  else if (viewing === "pdf")
    view = (
      <iframe className="rd-pdf" title={item.name} src={model as string} />
    );
  else if (viewing === "table") view = <TableView sheet={model as Sheet} />;
  else view = <WorkbookView workbook={model as Workbook} />;
  return (
    <>
      {view}
      {corner}
    </>
  );
}

/** The page a reader sits inside, when it is not the whole page itself. */
export type ReaderHost = {
  /** Places in the host's own bar for the open file's name and its download button. */
  name: HTMLElement | null;
  actions: HTMLElement | null;
  /** Puts the files in a strip above the view, for a host with little width to spare. */
  stacked: boolean;
  /** A file the person picked elsewhere on the page. A new object opens it again. */
  pick: { name: string } | null;
};

/** A v3 share: one file read in place, or a set of files down a rail of tiles. */
export default function UniversalReader({
  link,
  proof,
  page,
  scrollRef,
  scroll,
  within,
}: {
  link: ShareLink;
  proof: string;
  page: SealedPage;
  scrollRef: RefObject<ScrollPos>;
  scroll: ScrollPos;
  within?: ReaderHost;
}) {
  const loader = useMemo(
    () => new ChunkedAssetLoader(link, proof, page),
    [link, proof, page],
  );
  const store = useMemo(() => new ReaderStore(loader), [loader]);
  const run = useMemo(() => queue(2), []);
  const items = useMemo(
    () => (page.items?.length ? page.items : [fallbackItem(page)]),
    [page],
  );
  const narrow = useNarrow();
  const stacked = within ? within.stacked : narrow;
  const selfHosted = useAuthConfig().provider === "oidc";
  const [index, setIndex] = useState(() =>
    Math.max(
      0,
      items.findIndex((item) => item.id === remembered.get(link.id)),
    ),
  );
  const [startScroll, setStartScroll] = useState(scroll);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [toast, setToast] = useState<{
    text: string;
    at: number;
    failed?: boolean;
  } | null>(null);
  const rail = useRef<HTMLDivElement | null>(null);
  const item = items[Math.min(index, items.length - 1)];
  const single = items.length === 1;

  useEffect(() => () => store.close(), [store]);

  useEffect(() => {
    remembered.set(link.id, item.id);
    rail.current
      ?.querySelector(".on")
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [link.id, item.id]);

  useEffect(() => {
    if (!toast) return;
    const timer = setTimeout(() => setToast(null), 2200);
    return () => clearTimeout(timer);
  }, [toast]);

  function choose(at: number) {
    if (at === index) return;
    scrollRef.current = { x: 0, y: 0 };
    setStartScroll(scrollRef.current);
    setIndex(at);
  }

  const pick = within?.pick ?? null;
  const [picked, setPicked] = useState(pick);
  if (pick !== picked) {
    setPicked(pick);
    const at = pick ? items.findIndex(({ name }) => name === pick.name) : -1;
    if (at >= 0 && at !== index) {
      setStartScroll({ x: 0, y: 0 });
      setIndex(at);
    }
  }

  async function busyWhile(
    key: string,
    text: string,
    work: () => Promise<void>,
  ) {
    if (busy.has(key)) return;
    setBusy((now) => new Set(now).add(key));
    setToast({ text: `Downloading ${text}`, at: Date.now() });
    try {
      await work();
    } catch {
      setToast({
        text: `Could not download ${text}`,
        at: Date.now(),
        failed: true,
      });
    } finally {
      setBusy((now) => {
        const next = new Set(now);
        next.delete(key);
        return next;
      });
    }
  }

  function downloadOne(one: SharedDeliverableItem) {
    void busyWhile(one.id, downloadName(one), async () =>
      saveFile(await store.blob(one), downloadName(one)),
    );
  }

  function downloadAll() {
    void busyWhile("all", `${items.length} files`, async () => {
      const files = [];
      for (const one of items) {
        const blob = await store.blob(one);
        files.push({
          name: downloadName(one),
          bytes: new Uint8Array(await blob.arrayBuffer()),
        });
      }
      const title = (page.title || "Shared files")
        .replace(/[\\/:*?"<>|]+/g, " ")
        .trim();
      saveFile(storedZip(files), `${title || "Shared files"}.zip`);
    });
  }

  function onRailKey(event: KeyboardEvent<HTMLDivElement>) {
    const back =
      event.key === "ArrowUp" || (stacked && event.key === "ArrowLeft");
    const ahead =
      event.key === "ArrowDown" || (stacked && event.key === "ArrowRight");
    if (!back && !ahead) return;
    event.preventDefault();
    choose(Math.min(items.length - 1, Math.max(0, index + (back ? -1 : 1))));
  }

  const itemBusy = busy.has(item.id);
  const canDownload = Boolean(item.assetRef || item.html);
  const name = (
    <span className="rd-name" title={item.name}>
      <img src={iconOf(item)} alt="" />
      <span>{item.name}</span>
    </span>
  );
  const actions = canDownload ? (
    <button
      type="button"
      className="sh-btn q rd-download"
      disabled={itemBusy}
      aria-busy={itemBusy}
      aria-label={`Download ${downloadName(item)}`}
      onClick={() => downloadOne(item)}
    >
      <IconDownload size={15} />
      <span>Download</span>
    </button>
  ) : null;
  const className = [
    within ? "rq-doc" : "shared-page",
    "rd",
    single ? "single" : "set",
    stacked ? "stacked" : "",
  ].join(" ");
  return (
    <div className={className.trim()}>
      {within ? (
        <>
          {within.name ? createPortal(name, within.name) : null}
          {within.actions ? createPortal(actions, within.actions) : null}
        </>
      ) : selfHosted ? null : (
        <ReaderBar
          center={name}
          sealed={
            single
              ? "Only people with the full link can open this file."
              : "Only people with the full link can open this set of files."
          }
          actions={actions}
        />
      )}
      <div className="rd-body">
        {single ? null : (
          <nav className="rd-rail" aria-label="Files">
            <div className="rd-rail-head">
              <span className="rd-label">Files</span>
              <span className="rd-hair" />
              <button
                type="button"
                className="rd-icon-button"
                title="Download all"
                aria-label="Download all"
                disabled={busy.has("all")}
                aria-busy={busy.has("all")}
                onClick={downloadAll}
              >
                <IconDownload size={15} />
              </button>
            </div>
            <div
              ref={rail}
              className="rd-rows"
              role="listbox"
              tabIndex={0}
              aria-label="Files"
              aria-activedescendant={`rd-${item.id}`}
              onKeyDown={onRailKey}
            >
              {items.map((each, at) => (
                <div
                  key={each.id}
                  id={`rd-${each.id}`}
                  role="option"
                  aria-selected={at === index}
                  className={at === index ? "rd-row on" : "rd-row"}
                  onClick={() => choose(at)}
                >
                  <Tile item={each} store={store} run={run} narrow={stacked} />
                  <span className="rd-row-text">
                    <span className="rd-row-name">{each.name}</span>
                    <span className="rd-row-meta">{each.shortSummary}</span>
                  </span>
                </div>
              ))}
            </div>
          </nav>
        )}
        <main className="rd-view">
          <Viewer
            key={item.id}
            item={item}
            page={page}
            loader={loader}
            store={store}
            scrollRef={scrollRef}
            scroll={startScroll}
            busy={itemBusy}
            corner={
              selfHosted && !within && canDownload ? (
                <button
                  type="button"
                  className="sh-btn q rd-float"
                  disabled={itemBusy}
                  aria-busy={itemBusy}
                  title="Download"
                  aria-label={`Download ${downloadName(item)}`}
                  onClick={() => downloadOne(item)}
                >
                  <IconDownload size={15} />
                </button>
              ) : null
            }
            onDownload={() => downloadOne(item)}
          />
        </main>
      </div>
      {toast ? (
        <div key={toast.at} className="rd-toast" role="status">
          {toast.failed ? null : <IconCheck size={14} />}
          {toast.text}
        </div>
      ) : null}
    </div>
  );
}
