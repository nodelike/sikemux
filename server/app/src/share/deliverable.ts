export type SharedDeliverableKind =
  | "workbook"
  | "deck"
  | "pdf"
  | "document"
  | "image"
  | "table"
  | "markdown"
  | "html"
  | "artifact"
  | "code"
  | "audio"
  | "video"
  | "archive"
  | "file";

const DELIVERABLE_KINDS = new Set<string>([
  "workbook",
  "deck",
  "pdf",
  "document",
  "image",
  "table",
  "markdown",
  "html",
  "artifact",
  "code",
  "audio",
  "video",
  "archive",
  "file",
]);

export interface SharedDeliverableMeta {
  sheets?: string[];
  sheetCount?: number;
  slideCount?: number;
  pageCount?: number;
  rowCount?: number;
  columnCount?: number;
  width?: number;
  height?: number;
  lineCount?: number;
  notesStripped?: boolean;
}

export interface SharedDeliverableItem {
  id: string;
  name: string;
  title: string;
  kind: SharedDeliverableKind;
  mime: string;
  extension?: string;
  size: number;
  summary: string;
  shortSummary: string;
  assetRef?: string;
  html?: string;
  htmlAssetRef?: string;
  thumbAssetRef?: string;
  meta?: SharedDeliverableMeta;
}

export interface InlineShareAsset {
  mime: string;
  size: number;
  base64: string;
}

function asNonNegativeInt(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
    ? value
    : undefined;
}

function parseMeta(value: unknown): SharedDeliverableMeta | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value))
    return undefined;
  const raw = value as Record<string, unknown>;
  const meta: SharedDeliverableMeta = {};
  if (
    Array.isArray(raw.sheets) &&
    raw.sheets.every((entry) => typeof entry === "string")
  ) {
    meta.sheets = raw.sheets;
  }
  const sheetCount = asNonNegativeInt(raw.sheetCount);
  if (sheetCount !== undefined) meta.sheetCount = sheetCount;
  const slideCount = asNonNegativeInt(raw.slideCount);
  if (slideCount !== undefined) meta.slideCount = slideCount;
  const pageCount = asNonNegativeInt(raw.pageCount);
  if (pageCount !== undefined) meta.pageCount = pageCount;
  const rowCount = asNonNegativeInt(raw.rowCount);
  if (rowCount !== undefined) meta.rowCount = rowCount;
  const columnCount = asNonNegativeInt(raw.columnCount);
  if (columnCount !== undefined) meta.columnCount = columnCount;
  const width = asNonNegativeInt(raw.width);
  if (width !== undefined) meta.width = width;
  const height = asNonNegativeInt(raw.height);
  if (height !== undefined) meta.height = height;
  const lineCount = asNonNegativeInt(raw.lineCount);
  if (lineCount !== undefined) meta.lineCount = lineCount;
  if (typeof raw.notesStripped === "boolean")
    meta.notesStripped = raw.notesStripped;
  return Object.keys(meta).length > 0 ? meta : undefined;
}

export function parseDeliverableItems(
  value: unknown,
): SharedDeliverableItem[] | null {
  if (!Array.isArray(value) || value.length === 0) return null;
  const items: SharedDeliverableItem[] = [];
  for (const raw of value) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const item = raw as Record<string, unknown>;
    const size = asNonNegativeInt(item.size);
    if (
      typeof item.id !== "string" ||
      typeof item.name !== "string" ||
      typeof item.title !== "string" ||
      typeof item.kind !== "string" ||
      typeof item.mime !== "string" ||
      typeof item.summary !== "string" ||
      typeof item.shortSummary !== "string" ||
      size === undefined
    ) {
      return null;
    }
    const kind: SharedDeliverableKind = DELIVERABLE_KINDS.has(item.kind)
      ? (item.kind as SharedDeliverableKind)
      : "file";
    const parsed: SharedDeliverableItem = {
      id: item.id,
      name: item.name,
      title: item.title,
      kind,
      mime: item.mime,
      size,
      summary: item.summary,
      shortSummary: item.shortSummary,
    };
    if (typeof item.extension === "string") parsed.extension = item.extension;
    if (typeof item.assetRef === "string") parsed.assetRef = item.assetRef;
    if (typeof item.html === "string") parsed.html = item.html;
    if (typeof item.htmlAssetRef === "string")
      parsed.htmlAssetRef = item.htmlAssetRef;
    if (typeof item.thumbAssetRef === "string")
      parsed.thumbAssetRef = item.thumbAssetRef;
    const meta = parseMeta(item.meta);
    if (meta) parsed.meta = meta;
    items.push(parsed);
  }
  return items;
}

export function parseInlineAssets(
  value: unknown,
): Record<string, InlineShareAsset> | null {
  if (value === undefined || value === null) return {};
  if (typeof value !== "object" || Array.isArray(value)) return null;
  const out: Record<string, InlineShareAsset> = {};
  for (const [ref, raw] of Object.entries(value as Record<string, unknown>)) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const entry = raw as Record<string, unknown>;
    const size = asNonNegativeInt(entry.size);
    if (
      typeof entry.mime !== "string" ||
      typeof entry.base64 !== "string" ||
      size === undefined
    ) {
      return null;
    }
    out[ref] = { mime: entry.mime, size, base64: entry.base64 };
  }
  return out;
}

export function decodeBase64Bytes(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64);
  const out = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}
