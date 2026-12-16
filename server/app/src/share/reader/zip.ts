/** Reads entries out of a ZIP (xlsx, pptx) with the browser's own inflate. */
export interface ZipEntry {
  name: string;
  method: number;
  compressed: number;
  size: number;
  offset: number;
}

export class Zip {
  private readonly bytes: Uint8Array;
  private readonly view: DataView;
  readonly entries = new Map<string, ZipEntry>();
  private readonly texts = new Map<string, Promise<string | null>>();

  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.readDirectory();
  }

  private readDirectory() {
    const { view, bytes } = this;
    let end = -1;
    for (
      let i = bytes.length - 22;
      i >= Math.max(0, bytes.length - 65_557);
      i--
    )
      if (view.getUint32(i, true) === 0x06054b50) {
        end = i;
        break;
      }
    if (end < 0) throw new Error("not a zip");
    let count = view.getUint16(end + 10, true);
    let dir = view.getUint32(end + 16, true);
    const locator = end - 20;
    if (locator >= 0 && view.getUint32(locator, true) === 0x07064b50) {
      const end64 = Number(view.getBigUint64(locator + 8, true));
      if (view.getUint32(end64, true) === 0x06064b50) {
        count = Number(view.getBigUint64(end64 + 32, true));
        dir = Number(view.getBigUint64(end64 + 48, true));
      }
    }
    const decoder = new TextDecoder();
    let at = dir;
    for (let n = 0; n < count && at + 46 <= bytes.length; n++) {
      if (view.getUint32(at, true) !== 0x02014b50) break;
      const method = view.getUint16(at + 10, true);
      let compressed = view.getUint32(at + 20, true);
      let size = view.getUint32(at + 24, true);
      const nameLength = view.getUint16(at + 28, true);
      const extraLength = view.getUint16(at + 30, true);
      const commentLength = view.getUint16(at + 32, true);
      let offset = view.getUint32(at + 42, true);
      const name = decoder.decode(
        bytes.subarray(at + 46, at + 46 + nameLength),
      );
      let extra = at + 46 + nameLength;
      const extraEnd = extra + extraLength;
      while (extra + 4 <= extraEnd) {
        const id = view.getUint16(extra, true);
        const length = view.getUint16(extra + 2, true);
        if (id === 1) {
          let field = extra + 4;
          const take = () => {
            const value = Number(view.getBigUint64(field, true));
            field += 8;
            return value;
          };
          if (size === 0xffffffff) size = take();
          if (compressed === 0xffffffff) compressed = take();
          if (offset === 0xffffffff) offset = take();
        }
        extra += 4 + length;
      }
      this.entries.set(name, { name, method, compressed, size, offset });
      at = extraEnd + commentLength;
    }
  }

  has(name: string): boolean {
    return this.entries.has(name);
  }

  async read(name: string): Promise<Uint8Array | null> {
    const entry = this.entries.get(name);
    if (!entry) return null;
    const { view } = this;
    const local = entry.offset;
    if (view.getUint32(local, true) !== 0x04034b50) return null;
    const start =
      local +
      30 +
      view.getUint16(local + 26, true) +
      view.getUint16(local + 28, true);
    const raw = this.bytes.subarray(start, start + entry.compressed);
    if (entry.method === 0) return raw;
    if (entry.method !== 8) return null;
    const stream = new Blob([raw as Uint8Array<ArrayBuffer>])
      .stream()
      .pipeThrough(new DecompressionStream("deflate-raw"));
    return new Uint8Array(await new Response(stream).arrayBuffer());
  }

  text(name: string): Promise<string | null> {
    let text = this.texts.get(name);
    if (!text) {
      text = this.read(name).then((bytes) =>
        bytes ? new TextDecoder().decode(bytes) : null,
      );
      this.texts.set(name, text);
    }
    return text;
  }

  async xml(name: string): Promise<Document | null> {
    const text = await this.text(name);
    if (text === null) return null;
    const doc = new DOMParser().parseFromString(text, "application/xml");
    return doc.getElementsByTagName("parsererror").length ? null : doc;
  }
}

/** Resolves a relationship target against the part that points at it. */
export function resolvePart(from: string, target: string): string {
  if (target.startsWith("/")) return target.slice(1);
  const parts = from.split("/").slice(0, -1);
  for (const piece of target.split("/")) {
    if (piece === "..") parts.pop();
    else if (piece && piece !== ".") parts.push(piece);
  }
  return parts.join("/");
}

export function relsPath(part: string): string {
  const slash = part.lastIndexOf("/");
  return `${part.slice(0, slash + 1)}_rels/${part.slice(slash + 1)}.rels`;
}

export interface Rel {
  id: string;
  type: string;
  target: string;
  external: boolean;
}

export async function readRels(zip: Zip, part: string): Promise<Rel[]> {
  const doc = await zip.xml(relsPath(part));
  if (!doc) return [];
  return Array.from(doc.getElementsByTagName("Relationship"), (rel) => {
    const external = rel.getAttribute("TargetMode") === "External";
    const target = rel.getAttribute("Target") ?? "";
    return {
      id: rel.getAttribute("Id") ?? "",
      type: rel.getAttribute("Type") ?? "",
      target: external ? target : resolvePart(part, target),
      external,
    };
  });
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i++)
    crc = CRC_TABLE[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

function uniqueNames(names: string[]): string[] {
  const seen = new Set<string>();
  return names.map((name) => {
    const clean = name.replace(/[\\/]+/g, "_") || "file";
    let candidate = clean;
    const dot = clean.lastIndexOf(".");
    const stem = dot > 0 ? clean.slice(0, dot) : clean;
    const ext = dot > 0 ? clean.slice(dot) : "";
    for (let n = 2; seen.has(candidate.toLowerCase()); n++)
      candidate = `${stem} (${n})${ext}`;
    seen.add(candidate.toLowerCase());
    return candidate;
  });
}

/** One stored (uncompressed) ZIP of the given files, for Download all. */
export function storedZip(files: { name: string; bytes: Uint8Array }[]): Blob {
  const encoder = new TextEncoder();
  const names = uniqueNames(files.map((file) => file.name));
  const parts: BlobPart[] = [];
  const central: Uint8Array[] = [];
  let offset = 0;
  const now = new Date();
  const time =
    (now.getHours() << 11) | (now.getMinutes() << 5) | (now.getSeconds() >> 1);
  const date =
    ((now.getFullYear() - 1980) << 9) |
    ((now.getMonth() + 1) << 5) |
    now.getDate();
  const zip64 = files.some((file) => file.bytes.length >= 0xffffffff);
  if (zip64) throw new Error("file too large to zip");
  files.forEach((file, index) => {
    const name = encoder.encode(names[index]);
    const crc = crc32(file.bytes);
    const size = file.bytes.length;
    const local = new DataView(new ArrayBuffer(30));
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, 20, true);
    local.setUint16(6, 0x0800, true);
    local.setUint16(10, time, true);
    local.setUint16(12, date, true);
    local.setUint32(14, crc, true);
    local.setUint32(18, size, true);
    local.setUint32(22, size, true);
    local.setUint16(26, name.length, true);
    parts.push(local.buffer, name, file.bytes as Uint8Array<ArrayBuffer>);
    const entry = new DataView(new ArrayBuffer(46 + name.length));
    entry.setUint32(0, 0x02014b50, true);
    entry.setUint16(4, 20, true);
    entry.setUint16(6, 20, true);
    entry.setUint16(8, 0x0800, true);
    entry.setUint16(12, time, true);
    entry.setUint16(14, date, true);
    entry.setUint32(16, crc, true);
    entry.setUint32(20, size, true);
    entry.setUint32(24, size, true);
    entry.setUint16(28, name.length, true);
    entry.setUint32(42, offset, true);
    const entryBytes = new Uint8Array(entry.buffer);
    entryBytes.set(name, 46);
    central.push(entryBytes);
    offset += 30 + name.length + size;
  });
  const centralSize = central.reduce((sum, entry) => sum + entry.length, 0);
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, files.length, true);
  end.setUint16(10, files.length, true);
  end.setUint32(12, centralSize, true);
  end.setUint32(16, offset, true);
  return new Blob(
    [
      ...parts,
      ...central.map((entry) => entry as Uint8Array<ArrayBuffer>),
      end.buffer,
    ],
    {
      type: "application/zip",
    },
  );
}
