import type {
  ChunkedAssetLoader,
  SharedDeliverableItem,
} from "../chunkedAssets.ts";
import { extensionOf } from "./fileKinds.ts";
import { type OpenDeck, openDeck } from "./pptx.ts";
import {
  openWorkbook,
  parseDelimited,
  type Sheet,
  type Workbook,
} from "./table.ts";

/** Above these sizes a file is offered as a download instead of being read in the page. */
export const PARSE_CAP = 64 << 20;
export const VIEW_CAP = 128 << 20;
export const TILE_CAP = 8 << 20;

export type Viewing =
  | { kind: "frame" }
  | { kind: "image" }
  | { kind: "pdf" }
  | { kind: "table" }
  | { kind: "workbook" }
  | { kind: "deck" }
  | { kind: "card" };

const PICTURES = /^image\/(png|jpeg|gif|webp|avif|bmp)$/;

// Blob URLs share this page's origin, so only types that cannot run script get one.
function safeType(mime: string): string {
  return mime === "application/pdf" || PICTURES.test(mime)
    ? mime
    : "application/octet-stream";
}

export function viewingOf(item: SharedDeliverableItem): Viewing {
  if (item.html) return { kind: "frame" };
  if (!item.assetRef) return { kind: "card" };
  const extension = extensionOf(item);
  const fits = (cap: number) => item.size <= cap;
  if (item.kind === "image" && PICTURES.test(item.mime) && fits(VIEW_CAP))
    return { kind: "image" };
  if (item.kind === "pdf" && fits(VIEW_CAP) && navigator.pdfViewerEnabled)
    return { kind: "pdf" };
  if (
    (item.kind === "table" || extension === "csv" || extension === "tsv") &&
    fits(PARSE_CAP)
  )
    return { kind: "table" };
  if (
    item.kind === "workbook" &&
    (extension === "xlsx" || extension === "xlsm") &&
    fits(PARSE_CAP)
  )
    return { kind: "workbook" };
  if (item.kind === "deck" && extension === "pptx" && fits(PARSE_CAP))
    return { kind: "deck" };
  return { kind: "card" };
}

/** Names a download the way the sharer named the file, adding `.html` to bare pages. */
export function downloadName(item: SharedDeliverableItem): string {
  if (item.assetRef || /\.html?$/i.test(item.name)) return item.name;
  return `${item.name || "page"}.html`;
}

/** Everything the reader decrypted or parsed, kept per item so switching files never refetches. */
export class ReaderStore {
  private readonly loader: ChunkedAssetLoader;
  private readonly made = new Map<string, Promise<unknown>>();
  private readonly urls: string[] = [];

  constructor(loader: ChunkedAssetLoader) {
    this.loader = loader;
  }

  private once<T>(key: string, make: () => Promise<T>): Promise<T> {
    let found = this.made.get(key) as Promise<T> | undefined;
    if (!found) {
      found = make();
      this.made.set(key, found);
      found.catch(() => this.made.delete(key));
    }
    return found;
  }

  bytes(ref: string): Promise<Uint8Array<ArrayBuffer>> {
    return this.once(`bytes:${ref}`, () => this.loader.readAll(ref));
  }

  async blob(item: SharedDeliverableItem): Promise<Blob> {
    if (!item.assetRef)
      return new Blob([item.html ?? ""], { type: "text/html" });
    const entry = this.loader.getEntry(item.assetRef);
    return new Blob([await this.bytes(item.assetRef)], {
      type: entry?.mime || item.mime || "application/octet-stream",
    });
  }

  url(ref: string, mime: string): Promise<string> {
    return this.once(`url:${ref}`, async () => {
      const type = safeType(mime);
      const url = URL.createObjectURL(
        new Blob([await this.bytes(ref)], { type }),
      );
      this.urls.push(url);
      return url;
    });
  }

  table(item: SharedDeliverableItem): Promise<Sheet> {
    return this.once(`table:${item.id}`, async () =>
      parseDelimited(
        new TextDecoder().decode(await this.bytes(item.assetRef ?? "")),
        item.name,
      ),
    );
  }

  workbook(item: SharedDeliverableItem): Promise<Workbook> {
    return this.once(`workbook:${item.id}`, async () =>
      openWorkbook(await this.bytes(item.assetRef ?? "")),
    );
  }

  deck(item: SharedDeliverableItem): Promise<OpenDeck> {
    return this.once(`deck:${item.id}`, async () => {
      const opened = await openDeck(await this.bytes(item.assetRef ?? ""));
      this.urls.push(...opened.urls);
      return opened;
    });
  }

  close() {
    for (const url of this.urls) URL.revokeObjectURL(url);
    this.urls.length = 0;
    this.made.clear();
  }
}

/** Resolves a promise into React state; `undefined` while waiting, an Error when it failed. */
export function settle<T>(
  promise: Promise<T>,
  set: (value: T | Error) => void,
): () => void {
  let live = true;
  promise.then(
    (value) => live && set(value),
    (error: unknown) =>
      live && set(error instanceof Error ? error : new Error(String(error))),
  );
  return () => {
    live = false;
  };
}
